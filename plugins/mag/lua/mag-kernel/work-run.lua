-- The work host's side of one run: everything a node's work needs beyond the
-- node itself. Conversation identities and model profiles for model nodes,
-- the compaction broker and capability provenance. The graph
-- runtime creates one per run through work-host.lua and talks to it through
-- `view`, the functions below and the host (work.lua).
--
-- view (supplied by the runtime):
--   done(id, done)                 a node's outputs and status
--   observe(event)                 publish a run-stamped observation event
--   bus(envelope)                  put a run-stamped envelope on the bus
--   next_collection_seq()          the run's next DynamicList collection number
--
-- Facts about the graph come in as arguments, never through callbacks: the
-- record goes into open, and which outputs something consumes into
-- consumed_outputs.

local graph_protocol = require("nefor.graph_protocol")
local compaction_broker = require("compaction-broker")
local compaction_policy = require("nefor.compaction_policy")
local json_data = require("nefor.json_copy")
local plain_data = require("plain-data")
local Work = require("work")

local M = {}

function M.result_store()
  local batches, latest = {}, {}

  local function take_results(handle)
    if #handle.results == 0 then return nefor.json.mark_array({}) end
    local batch = batches[handle.firing_id]
    if not batch or batch.executor ~= handle.executor then return nil, "unknown tool firing" end
    batches[handle.firing_id] = nil
    return batch.results, nil, batch.discard
  end

  -- A model in this process takes the batch it is waiting for. Nobody takes any
  -- other: its handle matters here only if it is the run's result or goes to
  -- an agent as its task, and that happens before the next batch.
  local function remember_results(handle, results, discard, awaited)
    if not awaited then
      if latest[handle.executor] then batches[latest[handle.executor]] = nil end
      latest[handle.executor] = handle.firing_id
    end
    batches[handle.firing_id] = { executor = handle.executor, results = results, discard = discard }
  end

  -- Whoever reads a run's result or a typed task hasn't followed the calls
  -- behind a tool handle in it, so there each reference carries its reply.
  local function with_replies(value)
    if not next(batches) then return value end
    local replies = {}
    return json_data.copy(value, function(source, copy)
      local batch = batches[source.firing_id]
      if batch and batch.executor == source.executor then
        for i, ref in ipairs(source.results) do replies[ref] = batch.results[i] end
      end
      local reply = replies[source] or {}
      for _, key in ipairs({ "output", "error", "output_path", "full_tool_output_path" }) do
        copy[key] = reply[key]
      end
    end)
  end
  return { remember_results = remember_results, take_results = take_results, with_replies = with_replies }
end

-- A leveled sink over the host's single `nefor.log(msg)`. Level and run scope
-- travel as a prefix, so interleaved concurrent-run logs stay attributable.
function M.logger(scope)
  local function at(level)
    return function(msg)
      nefor.log(string.format("[%s] [%s] %s", level, scope, msg))
    end
  end
  return { info = at("info"), warn = at("warn"), error = at("error") }
end

local function has_model_context(factory)
  return factory == "nefor.factory.llm" or factory == "llm"
      or factory == "nefor.factory.structured-output" or factory == "structured-output"
      or factory == "nefor.factory.structured-turn" or factory == "structured-turn"
      or factory == "nefor.factory.structured-prompt" or factory == "structured-prompt"
      or factory == "nefor.factory.run-tool" or factory == "run-tool"
end

local function lower_reasoning_effort(value)
  if value == nil then return nil end
  if type(value) == "string" then
    if value == "" then return nil, "reasoning_effort must be a non-empty string when present" end
    return value
  end
  if type(value) ~= "table" or type(value.present) ~= "boolean"
      or type(value.value) ~= "string" then
    return nil, "reasoning_effort must be a string or { present = Bool, value = String }"
  end
  local fields = 0
  for key in pairs(value) do
    if key ~= "present" and key ~= "value" then
      return nil, "reasoning_effort record has unknown field " .. tostring(key)
    end
    fields = fields + 1
  end
  if fields ~= 2 then
    return nil, "reasoning_effort record must contain exactly present and value"
  end
  if value.present then
    if value.value == "" then
      return nil, "reasoning_effort present=true requires a non-empty value"
    end
    return value.value
  end
  if value.value ~= "" then
    return nil, "reasoning_effort present=false requires an empty value"
  end
  return nil
end

local function lower_model_profile(value)
  if value == nil then return nil end
  if type(value) ~= "table" or type(value.present) ~= "boolean"
      or type(value.value) ~= "string" then
    return nil, "model_profile must be { present = Bool, value = String }"
  end
  local fields = 0
  for key in pairs(value) do
    if key ~= "present" and key ~= "value" then
      return nil, "model_profile record has unknown field " .. tostring(key)
    end
    fields = fields + 1
  end
  if fields ~= 2 then
    return nil, "model_profile record must contain exactly present and value"
  end
  if value.present then
    if value.value == "" then
      return nil, "model_profile present=true requires a non-empty value"
    end
    return value.value
  end
  if value.value ~= "" then
    return nil, "model_profile present=false requires an empty value"
  end
  return nil
end

-- meta: run_id, scope, session_id, principal, model_snapshot, conversation_id,
-- registry, log.
function M.new(meta, view)
  local log = meta.log
  local run = {
    scope = meta.scope,
    run_id = meta.run_id,
    session_id = meta.session_id,
    principal = meta.principal,
    model_snapshot = type(meta.model_snapshot) == "table"
      and plain_data.copy(meta.model_snapshot) or nil,
    conversation_id = meta.conversation_id
      or (tostring(meta.session_id or "sessionless") .. "/" .. tostring(meta.run_id)),
    actor_conversations = {},
    conversation_peers = {},
  }
  local bus_sink = view.bus
  local function bus(envelope)
    if type(envelope) == "table" then
      envelope.run_id = run.run_id
      bus_sink(envelope)
    end
  end
  local cap_seq = 0
  -- id -> wire -> true for every output a route, the result or an operation
  -- consumes, as of the run's latest modification.
  local consumed = {}
  local store = M.result_store()
  local take_results = store.take_results

  local function invocation_provenance(actor_id, capability_id, request)
    local provenance = {
      session_id = run.session_id,
      run_id = run.run_id,
      run_scope = run.scope,
      actor_id = actor_id,
      model_actor_id = run.conversation_peers[actor_id] or actor_id,
      capability_id = capability_id,
      principal = run.principal,
      conversation_id = run.actor_conversations[actor_id],
      root_conversation_id = run.conversation_id,
    }
    if type(request) == "table" then
      provenance.turn_id = request.turn_id
      if request.model_actor_id then provenance.model_actor_id = request.model_actor_id end
      if type(request.conversation_id) == "string" and request.conversation_id ~= "" then
        provenance.conversation_id = request.conversation_id
      end
      if type(request.provider) == "string" and request.provider ~= "" then
        provenance.provider = request.provider
      end
      if type(request.model) == "string" and request.model ~= "" then
        provenance.model = request.model
      end
    end
    return provenance
  end


  run.compaction = compaction_broker.new({
    scope = run.scope,
    emit = bus,
    live = function(id) return run.host.live(id) end,
    firing = function(id) return run.host:current_firing(id) end,
    resume = function(id, firing_id, continue) run.host:resume_work(id, firing_id, continue) end,
  })
  local function construct(record, emit)
    local actor_params = record.params or {}
    if has_model_context(record.factory) then
      local effective = {}
      for key, value in pairs(actor_params) do effective[key] = value end
      actor_params = effective
      local profile, profile_error = lower_model_profile(actor_params.model_profile)
      if profile_error then return nil, profile_error end
      actor_params.model_profile = nil
      local effort, effort_error = lower_reasoning_effort(actor_params.reasoning_effort)
      if effort_error then return nil, effort_error end
      actor_params.reasoning_effort = effort
      -- A snapshot is availability, not an instruction to replace authored settings.
      -- Only the actor's explicit profile binding selects from the launch snapshot.
      if profile ~= nil then
        local snapshot = run.model_snapshot
        if snapshot == nil then
          return nil, "model profile " .. string.format("%q", profile)
            .. " requires a run model_snapshot"
        end
        local selected = type(snapshot.profiles) == "table" and snapshot.profiles[profile] or nil
        if selected == nil then
          return nil, "model profile " .. string.format("%q", profile)
            .. " is absent from the run model_snapshot"
        end
        actor_params.provider = selected.provider
        actor_params.model = selected.model
        actor_params.reasoning_effort = selected.reasoning_effort
        actor_params.provider_options = plain_data.copy(selected.provider_options)
        actor_params.compaction_policy = selected.compaction_policy
      end
    end
    local explicit_conversation_id = type(actor_params.conversation_id) == "string"
        and actor_params.conversation_id ~= "" and actor_params.conversation_id or nil
    local conversation_peer = type(actor_params.conversation_peer) == "string"
        and actor_params.conversation_peer ~= "" and actor_params.conversation_peer or nil
    actor_params.conversation_peer = nil
    local peer_conversation_id = conversation_peer
      and run.actor_conversations[conversation_peer] or nil
    local is_executor = record.factory == "run-tool" or record.factory == "nefor.factory.run-tool"
    -- An external peer supplies its conversation on the firing, not at open.
    if not is_executor and conversation_peer and peer_conversation_id == nil then
      return nil, "conversation peer " .. string.format("%q", conversation_peer)
        .. " must be constructed before " .. string.format("%q", record.id)
    end
    local actor_conversation_id = (actor_params.root_conversation == true and run.conversation_id)
      or explicit_conversation_id or peer_conversation_id
      or tostring(run.conversation_id) .. "/turns/" .. tostring(run.run_id)
        .. "/actors/" .. tostring(record.id)
    run.actor_conversations[record.id] = actor_conversation_id
    run.conversation_peers[record.id] = conversation_peer
    local is_root_conversation = actor_conversation_id == run.conversation_id
    -- Tool dispatch shares model identity, but only provider actors consume policy.
    if has_model_context(record.factory) and not is_executor then
      local raw_policy = actor_params.compaction_policy
      if is_root_conversation and run.model_snapshot ~= nil then
        raw_policy = run.model_snapshot.compaction_policy
      end
      local policy, policy_error = compaction_policy.lower(raw_policy)
      if policy == nil then return nil, policy_error end
      actor_params.compaction_policy = compaction_policy.raw(policy)
    end
    local explicit_turn_id = type(actor_params.turn_id) == "string"
        and actor_params.turn_id ~= "" and actor_params.turn_id or nil
    local actor_turn_id = explicit_turn_id
      or (is_root_conversation and run.run_id or (run.run_id .. "/" .. tostring(record.id)))
    local outputs = {}
    for _, endpoint in ipairs(record.outputs or {}) do outputs[endpoint.wire] = true end
    local deps = {
      outputs = outputs,
      take_results = take_results,
      with_replies = store.with_replies,
      next_collection_seq = view.next_collection_seq,
      compaction = run.compaction.facet(record.id),
      -- Runs queued work in the firing that queued it.
      within_firing = function(firing_id, call) return run.host:within(record.id, firing_id, call) end,
      conversation = {
        take_results = take_results,
        id = actor_conversation_id,
        root_id = run.conversation_id,
        is_root = is_root_conversation,
        turn_id = actor_turn_id,
        provenance = {
          session_id = run.session_id,
          run_id = run.run_id,
          root_conversation_id = run.conversation_id,
          actor_id = record.id,
          factory = record.factory,
        },
        emit = function(fact)
          run.compaction.emit(fact)
        end,
      },
      prepare_diagnostic = function(diagnostic)
        diagnostic = diagnostic or {}
        local owned, diagnostic_error = plain_data.owned(diagnostic, "diagnostic")
        if not owned then
          log.warn("diagnostic dropped: " .. tostring(diagnostic_error))
          return nil
        end
        return graph_protocol.diagnostic {
          from = record.id,
          diagnostic = owned,
        }
      end,
    }
    deps.diagnostic = function(diagnostic)
      local event = deps.prepare_diagnostic(diagnostic)
      if not event then return false end
      view.observe(event)
      return true
    end
    if is_executor then
      deps.model_active = view.model_active
      if not peer_conversation_id and conversation_peer then
        deps.external_peer = conversation_peer
      end
      deps.remember_results = function(...)
        if not deps.unused_tool_handle() then store.remember_results(...) end
      end
      deps.unused_tool_handle = function()
        local wires = consumed[record.id]
        return not (wires and wires["generic-tool.ToolHandle"])
      end
    end
    return meta.registry:construct(record.factory, record.id, actor_params, emit, deps)
  end
  run.host = Work.new({
    construct = construct,
    done = view.done,
    bus = bus,
    observe = view.observe,
    invocation_provenance = invocation_provenance,
    gen_id = function()
      cap_seq = cap_seq + 1
      return run.scope .. "/cap-" .. tostring(cap_seq)
    end,
    log = log,
  })


  run.with_replies = store.with_replies
  function run.open(record) return run.host:open(record) end
  function run.fire(id, activation) return run.host:fire(id, activation) end

  -- `outputs`: a list of `{ id, wire }`, everything consumed after the run's
  -- latest modification.
  function run.consumed_outputs(outputs)
    consumed = {}
    for _, output in ipairs(outputs or {}) do
      local wires = consumed[output.id] or {}
      wires[output.wire] = true
      consumed[output.id] = wires
    end
  end

  function run.kill(id)
    run.host:kill(id)
    run.compaction.detach_owner(id)
  end

  return run
end

return M
