-- The work host's side of one run: everything a node's work needs beyond the
-- node itself. Conversation identities and model profiles for model nodes,
-- the compaction broker, deferred tool-feedback persistence, capability
-- provenance, and the structural nodes' collection numbering. The graph
-- runtime creates one per run through work-host.lua and talks to it through
-- `view`, the functions below and the hosts (work.lua).
--
-- view (supplied by the runtime):
--   done(id, done)                 a node's outputs and status
--   observe(event)                 publish a run-stamped observation event
--   bus(envelope)                  put a run-stamped envelope on the bus
--   capture(id, output, ordinal)   capture an arrival file without writing it
--   persist_captured(captured, ordinal, atomic)
--
-- Facts about the graph come in as arguments, never through callbacks: the
-- record goes into open, the stock feedback destination into claim_arrival,
-- and which outputs something consumes into consumed_outputs.

local graph_protocol = require("nefor.graph_protocol")
local compaction_broker = require("compaction-broker")
local compaction_policy = require("nefor.compaction_policy")
local feedback_acceptance = require("feedback-acceptance")
local new_writer_cohort = require("feedback-writer-cohort")
local plain_data = require("plain-data")
local Work = require("work")

local ok_persist, persistence = pcall(require, "output-persistence")
if not ok_persist then persistence = nil end

local M = {}

local current_writer_opening
local feedback_bank = require("feedback-slots").new(
  function(scope, ordinal, captured) return scope.write_feedback_snapshot(captured, ordinal) end)
-- A standalone kernel still uses eager persistence: without a valid stock
-- writer opening and exclusive stock route there is no deferred snapshot.
local sidecar_setting = os.getenv("NEFOR_DEFER_STOCK_TOOL_FEEDBACK")
local defer_stock_feedback = sidecar_setting == nil or sidecar_setting == "1"

-- The structural nodes: they carry the run's collection numbering and
-- constants, and do no work of their own.
local builtin_factories = {}
for _, name in ipairs({ "source", "host-port", "workflow-results", "dynamic-each", "dynamic-index", "dynamic-output" }) do
  builtin_factories[name] = true
  builtin_factories["nefor.factory." .. name] = true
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
      or factory == "nefor.factory.model-turn" or factory == "model-turn"
      or factory == "nefor.factory.model-prompt" or factory == "model-prompt"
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
  local sessions_root = nefor.fs and nefor.fs.sessions_root and nefor.fs.sessions_root()
  local bus_sink = view.bus
  local function bus(envelope)
    if type(envelope) == "table" then
      envelope.run_id = run.run_id
      bus_sink(envelope)
    end
  end
  local cap_seq = 0
  local collection_seq = 0
  local function next_collection_seq()
    collection_seq = collection_seq + 1
    return collection_seq
  end
  -- id -> wire -> true for every output a route, the result or an operation
  -- consumes, as of the run's latest modification.
  local consumed = {}
  -- id -> the host that opened the node.
  local hosts = {}

  local feedback_arrivals, feedback_writes = {}, {}
  local cohort_by_event = {}
  run.writer_receipt = function(body)
    local cohort = cohort_by_event[body.event_id]
    if cohort then cohort.written(body.event_id, body.sequence, body.opening_id) end
  end
  run.revoke_writer_opening = function()
    local pending = {}
    for _, cohort in pairs(cohort_by_event) do pending[cohort] = true end
    for cohort in pairs(pending) do cohort.revoke() end
  end
  local function artifact_outcome(ordinal, status, artifact)
    local arrival_id = feedback_arrivals[ordinal]
    if not arrival_id then return end
    feedback_arrivals[ordinal] = nil
    view.observe(graph_protocol.arrival_artifact {
      arrival_id = arrival_id, ordinal = ordinal, status = status,
      output_path = artifact and artifact.output_path or nil,
      output_relpath = artifact and artifact.output_relpath or nil,
    })
  end
  run.write_feedback_snapshot = function(captured, ordinal)
    local artifact, reason = view.persist_captured(captured, ordinal, true)
    if artifact then artifact_outcome(ordinal, "written", artifact); return "written", artifact end
    if reason == "already_exists" then artifact_outcome(ordinal, "collision"); return "terminal", "collision" end
    return "retry", reason or "write_failed"
  end
  run.pump_feedback = function()
    local pending = feedback_writes
    feedback_writes = {}
    for _, handle in ipairs(pending) do feedback_bank.fallback(run, handle) end
    return #pending > 0
  end
  run.flush_feedback = function(final)
    feedback_writes = {}
    local failures = feedback_bank.drain(run)
    if final then
      for ordinal in pairs(feedback_arrivals) do artifact_outcome(ordinal, "failed") end
    end
    if failures and #failures > 0 then log.warn("some original feedback artifacts could not be written") end
  end

  local function defer_feedback(sender, wire, output, arrival_source, ordinal, destination)
    if not defer_stock_feedback or wire ~= "generic-tool.ToolHandle" then return end
    local opening = current_writer_opening
    if not opening or opening.session_id ~= run.session_id then return end
    local results = output.value and output.value.results
    if not destination or type(results) ~= "table" or #results == 0 then return end
    local raw = {}
    for i, result in ipairs(results) do
      if type(result) ~= "table" or result.error ~= nil or type(result.output) ~= "string" then return end
      raw[i] = { id = result.id, name = result.name, output = result.output }
    end
    local captured = view.capture(sender, output, ordinal)
    if not captured then return end
    local handle = feedback_bank.hold(run, ordinal, captured)
    if not handle then return end
    feedback_arrivals[ordinal] = arrival_source.arrival_id
    local handoff, cancel_watch, writer_cohort, event_ids = { destination = destination }, nil, nil, {}
    local function clear_cohort()
      if writer_cohort then writer_cohort.terminal() end
      for _, id in ipairs(event_ids) do
        if cohort_by_event[id] == writer_cohort then cohort_by_event[id] = nil end
      end
    end
    function handoff.fallback()
      if handoff.closed then return end
      handoff.closed, raw = true, nil
      clear_cohort()
      if cancel_watch then cancel_watch(); cancel_watch = nil end
      feedback_writes[#feedback_writes + 1] = handle
    end
    function handoff.claim(expected, conversation_id, turn_id)
      if handoff.closed or handoff.claimed then return end
      if current_writer_opening ~= opening then handoff.fallback(); return end
      for i, original in ipairs(raw) do
        local item = expected[i]
        if not item or item.result ~= original.output or item.tool_call_id ~= original.id or item.name ~= original.name then
          handoff.fallback(); return
        end
        event_ids[#event_ids + 1] = item.result_event_id
        event_ids[#event_ids + 1] = item.message_event_id
      end
      local unique = {}
      for _, id in ipairs(event_ids) do
        if unique[id] or cohort_by_event[id] then handoff.fallback(); return end
        unique[id] = true
      end
      if #event_ids ~= 2 * #raw then handoff.fallback(); return end
      writer_cohort = new_writer_cohort(opening.opening_id, event_ids, function()
        handoff.closed = true
        clear_cohort()
        if cancel_watch then cancel_watch(); cancel_watch = nil end
        if feedback_bank.discard_accepted(run, handle) then feedback_arrivals[ordinal] = nil end
      end)
      writer_cohort.revoke = handoff.fallback
      for _, id in ipairs(event_ids) do cohort_by_event[id] = writer_cohort end
      local acceptance_observer = feedback_acceptance.new({ session_id = run.session_id, conversation_id = conversation_id,
        turn_id = turn_id, run_id = run.run_id, actor_id = destination }, expected,
        writer_cohort.exact_acceptance, handoff.fallback, writer_cohort.canonical)
      if acceptance_observer then
        -- Keep abort registration through the manager-to-writer interval.
        -- The acceptance observer itself is already done in that interval.
        cancel_watch = run.compaction.watch_feedback(destination, event_ids, acceptance_observer.observe, handoff.fallback, true)
      end
      if not cancel_watch then
        handoff.fallback(); return
      end
      handoff.claimed, raw = true, nil
    end
    return handoff
  end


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
    observer_failed = function() log.warn("private feedback receipt observer failed") end,
    writer_evidence = function(row)
      local opening = current_writer_opening
      if opening and row.opening_id == opening.opening_id and row.session_id == opening.session_id
          and run.session_id == row.session_id then run.writer_receipt(row) end
    end,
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
    if conversation_peer and peer_conversation_id == nil then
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
    if has_model_context(record.factory) and record.factory ~= "nefor.factory.run-tool"
        and record.factory ~= "run-tool" then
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
      next_collection_seq = next_collection_seq,
      compaction = run.compaction.facet(record.id),
      -- Runs queued work in the firing that queued it.
      within_firing = function(firing_id, call) return run.host:within(record.id, firing_id, call) end,
      conversation = {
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
    if record.factory == "run-tool" or record.factory == "nefor.factory.run-tool" then
      deps.unused_tool_handle = function()
        local wires = consumed[record.id]
        return not (wires and wires["generic-tool.ToolHandle"])
      end
      deps.persist_tool_slot = function(firing_id, index, output)
        -- The embedded kernel can run without a filesystem-backed session.
        if persistence and type(sessions_root) == "string" and sessions_root ~= "" then
          return persistence.persist_tool_slot(sessions_root, run.session_id, run.run_id, firing_id, index, output)
        end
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


  run.builtins = Work.new({
    construct = function(record, emit)
      local outputs = {}
      for _, endpoint in ipairs(record.outputs or {}) do outputs[endpoint.wire] = true end
      return meta.registry:construct(record.factory, record.id, record.params or {}, emit, {
        outputs = outputs,
        next_collection_seq = next_collection_seq,
        operation_collection_seq = record.operation_collection_seq,
      })
    end,
    done = view.done,
    observe = view.observe,
    log = log,
  })

  -- The host that runs a node: the structural nodes are the runtime's own.
  function run.host_for(record)
    return builtin_factories[record.factory] and run.builtins or run.host
  end

  function run.open(record)
    local host = run.host_for(record)
    local opened, err = host:open(record)
    if opened then hosts[record.id] = host end
    return opened, err
  end

  function run.fire(id, activation)
    local host = hosts[id]
    if not host then
      log.warn(string.format("actor '%s' was never opened", tostring(id)))
      return false
    end
    return host:fire(id, activation)
  end

  -- A ToolHandle arrival the runtime is about to persist: an exclusive stock
  -- feedback edge into `destination` (computed by the runtime) may defer its
  -- file until the conversation saved it.
  function run.claim_arrival(sender, wire, output, arrival, ordinal, destination)
    local handoff = defer_feedback(sender, wire, output, arrival, ordinal, destination)
    return handoff and run.host:token(handoff) or nil
  end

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
    local host = hosts[id]
    hosts[id] = nil
    if host then host:kill(id) end
    run.compaction.detach_owner(id)
  end

  function run.close()
    run.flush_feedback(true)
    feedback_bank.abandon(run)
  end

  return run
end

-- Session boundaries from the sessions actor: a fresh writer opening revokes
-- every deferred feedback cohort of the previous one. Returns true when the
-- event was a session boundary.
function M.session_boundary(from, body, runs)
  if body.kind ~= "sessions.session_start" and body.kind ~= "sessions.session_end" then return false end
  if not defer_stock_feedback or from ~= "sessions" then return true end
  local prior = current_writer_opening
  if body.kind == "sessions.session_end" and (not prior or prior.session_id ~= body.session_id) then return true end
  local opening_id = body.kind == "sessions.session_start" and body.writer_opening_id
  if prior and prior.opening_id == opening_id and prior.session_id == body.session_id then return true end
  for _, run in pairs(runs) do run.revoke_writer_opening() end
  current_writer_opening = nil
  if type(opening_id) == "string" and opening_id ~= "" and type(body.session_id) == "string" and body.session_id ~= "" then
    current_writer_opening = { session_id = body.session_id, opening_id = opening_id }
  end
  return true
end

return M
