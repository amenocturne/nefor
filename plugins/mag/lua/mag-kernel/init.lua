local graph_protocol = require("nefor.graph_protocol")
local run_result = require("libs.mag-run-result")
local compaction_broker = require("compaction-broker")
local feedback_persistence = require("feedback-persistence")
local feedback_acceptance = require("feedback-acceptance")
local new_writer_cohort = require("feedback-writer-cohort")
local current_writer_opening
local feedback_bank = require("feedback-slots").new(128, 16 * 1024 * 1024,
  function(scope, ordinal, captured) return scope.write_feedback_snapshot(captured, ordinal) end)
-- A standalone kernel still uses eager persistence: without a valid stock
-- writer opening and exclusive stock route there is no deferred snapshot.
local sidecar_setting = os.getenv("NEFOR_DEFER_STOCK_TOOL_FEEDBACK")
local defer_stock_feedback = sidecar_setting == nil or sidecar_setting == "1"
local compaction_policy = require("nefor.compaction_policy")
-- plugins/mag/lua/mag-kernel/init.lua — MAG actor-kernel entry.
--
-- Loaded by the `mag` plugin's embedded Lua VM at startup. This module is
-- the wiring layer: it adapts the host `nefor` surface into the plain
-- dependencies the kernel modules expect, builds the factory registry (the
-- trait layer composition validates against — see registry.lua, shape.lua),
-- and manages RUN CONTEXTS: one per `mag.execute`, each with its own
-- inventory (the fold over graph modifications — see inventory.lua,
-- plugins/mag/docs/actor-model.md, docs/ir.md), router, modification log,
-- and observer. Runs are concurrent: a context is created at begin_run,
-- lives while its constellation works, and is dropped at end_run
-- (complete / failed / superseded). Nothing crosses contexts — routes,
-- sends, correlations, and firing state all resolve within one run.
--
-- `nefor.log` is a host binding that writes to the plugin's tracing
-- subscriber (stderr). The kernel must never write to stdout — that is the
-- NCP wire. The host sets `package.path` to this directory before loading,
-- so sibling modules resolve by bare name (`require("inventory")`).

local inventory = require("inventory")
local Registry = require("registry")
local routing = require("routing")
local modlog = require("modlog")
local observer = require("observer")
local plain_data = require("plain-data")
local operations = require("operations")
local Topology = require("topology")
local stub = require("factories.stub")
local sink = require("factories.sink")
local source = require("factories.source")
local llm = require("factories.llm")
local structured_output = require("factories.structured-output")
local dynamic_each = require("factories.dynamic-each")
local dynamic_index = require("factories.dynamic-index")
local dynamic_output = require("factories.dynamic-output")
local dynamic_all = require("factories.dynamic-all")
local retry_gate = require("factories.retry-gate")
local nudges = require("factories.nudges")

-- Shared per-node output persistence (lua/libs/output-persistence). The mag
-- plugin host currently exposes only nefor.log (plugins/mag/src/kernel.rs,
-- install_nefor) and points package.path at the kernel directory alone, so this
-- require degrades to nil there and persistence becomes a no-op. Expose the lib
-- on package.path plus nefor.fs/json/sessions on the host to activate it.
local ok_persist, persistence = pcall(require, "output-persistence")
if not ok_persist then
  nefor.log("[warn] output-persistence lib not on package.path; per-node "
    .. "output persistence disabled (runs will report persisted=false): "
    .. tostring(persistence))
  persistence = nil
end
local run_tool = require("factories.run-tool")
local tool_result = require("factories.tool-result")
local adapter = require("factories.adapter")
local process = require("factories.process")
local worktree_create = require("factories.worktree-create")
local worktree_open = require("factories.worktree-open")

-- Adapt the host's single `nefor.log(msg)` function into the leveled sink
-- the kernel modules expect. Level travels as a prefix (plus the run scope,
-- so interleaved concurrent-run logs stay attributable) — the one host
-- binding covers info/warn/error without a wider native surface.
local function make_logger(scope)
  local function at(level)
    return function(msg)
      nefor.log(string.format("[%s] [%s] %s", level, scope, msg))
    end
  end
  return { info = at("info"), warn = at("warn"), error = at("error") }
end

-- Build the registry and seed the factories shipped with the kernel. The
-- registry is read-only after seeding and shared by every run context.
local host_ports = require("host-ports")

local function build_registry()
  local reg = Registry.new()
  local function seed(mod)
    local _, err = reg:register({ declaration = mod.declaration, construct = mod.construct })
    if err then
      error("mag-kernel: failed to register factory '" .. tostring(mod.declaration and mod.declaration.name) .. "': " .. err)
    end
  end
  seed(stub)
  seed(sink)
  seed(source)
  seed(require("factories.host-port"))
  seed(llm)
  seed(llm.full_turn)
  seed(llm.prompt_only)
  seed(structured_output)
  seed(structured_output.full_turn)
  seed(structured_output.prompt_only)
  seed(dynamic_each)
  seed(dynamic_index)
  seed(dynamic_output)
  seed(dynamic_all)
  seed(retry_gate)
  seed(nudges)
  seed(nudges.until_completion)
  seed(require("factories.options"))
  seed(run_tool)
  seed(tool_result)
  seed(adapter)
  seed(process.exec)
  seed(process.script)
  seed(worktree_create)
  seed(worktree_open)
  return reg
end

nefor.log("mag-kernel loading")

local registry = build_registry()

-- ── run contexts ────────────────────────────────────────────────────────────
--
-- runs: run_id → context. Each context is a complete kernel-in-miniature:
-- inventory + router + modlog + observer, plus the host-facing run state
-- (terminal captures, last persisted path). A fresh context IS starting from
-- NullGraph — this replaces the old kill-sweep-and-clear a single global
-- constellation needed per execute.
--
-- Wire-id scoping: two concurrent runs of the same program author identical
-- actor ids, so anything the kernel puts on the SHARED bus that must resolve
-- back to one run carries the run's scope token as a `<scope>/` prefix:
--
--   * capability correlation ids:  r3/cap-7
--   * provider chat handles:       r3/agent.llm@r2
--
-- The scope token `r<K>` is kernel-session-monotone (never reused, even
-- across begin_run/end_run of the same run_id). The prefixed strings stay
-- opaque downstream — the bridge and the providers key on exact match, never
-- parse. Inside a context ids stay unscoped: actors, routes, refs, and events
-- all speak the program's own names; scoping happens only at the bus seam.
local runs = {}
local run_seq = 0

-- Modification-log JSONL sink (one line per entry; docs/ir.md). No host fs/json
-- surface yet, so entries are traced until it lands; the in-memory log is
-- always retained regardless.
local function persist_modlog_entry(entry)
  nefor.log(string.format("[modlog] #%d %s",
    tonumber(entry.seq) or -1, tostring(entry.outcome)))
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

-- Build one run context. `meta` carries the host-provided run identity
-- (run_id/parent_run_id/run_name/session_id/model_snapshot) — injected, never ambient
-- (docs/ir.md).
local apply_with_logical_nodes
local apply_typed_delta

local function new_run_context(meta)
  run_seq = run_seq + 1
  local scope = "r" .. tostring(run_seq)
  local log = make_logger(scope)

  local ctx = {
    scope = scope,
    run_id = meta.run_id,
    parent_run_id = meta.parent_run_id,
    run_name = meta.run_name,
    session_id = meta.session_id,
    principal = meta.principal,
    model_snapshot = type(meta.model_snapshot) == "table"
      and plain_data.copy(meta.model_snapshot) or nil,
    conversation_id = meta.conversation_id
      or (tostring(meta.session_id or "sessionless") .. "/" .. tostring(meta.run_id)),
    actor_conversations = {},
    conversation_peers = {},
    last_output_path = nil,
    last_output_ordinal = 0,
    run_complete = nil,
    run_complete_taken = false,
    terminal_settlement = nil,
    run_failed = nil,
    operations = {},
    operation_queue = {},
    operation_draining = false,
    pending_completion = nil,
    emission_seq = 0,
    observation_seq = 0,
    operation_error = nil,
    operation_failed = false,
    logical_paths = {},
    logical_actors = {},
  }

  -- Every graph lifecycle event is broadcast on the NCP bus as
  -- a Body::Event (via the host's nefor.emit queue, drained by the plugin
  -- after each kernel call) and stamped with this run's id — every
  -- kernel→control-plane event carries run_id, so consumers key overlapping
  -- runs apart. The run-complete event additionally carries the sink's
  -- persisted output PATH (control plane reads paths, never node data) and is
  -- captured so the host can settle the execute reply.
  local function stamp_event(event)
    event.run_id = ctx.run_id
    ctx.observation_seq = ctx.observation_seq + 1
    event.observation_seq = ctx.observation_seq
    event.at_ms = type(nefor.now_ms) == "function" and nefor.now_ms() or nil
    return event
  end

  local function emit_event(event)
    if type(event) ~= "table" then return end
    stamp_event(event)
    if event.kind == graph_protocol.run_failed.kind then
      -- An unhandled actor failure (routing.lua apply_completion). Stash it
      -- for take_run_failed so the host fails the run with the detail
      -- surfaced.
      ctx.run_failed = {
        error = event.error,
        failure = event.failure,
        from = event.from,
      }
    end
    nefor.emit(event)
  end

  -- Output persistence reuses output-persistence's
  -- session layout (sessions/<id>/mag/runs/<run>/@arrival-<ordinal>.output). The run DIR is
  -- keyed by run_id, not run_name: the lead's run_name is the bare program name
  -- and two concurrent runs of the same program would collide on it, while the
  -- run_id is minted unique per dispatch (and embeds the name, so the layout
  -- stays readable). Consumers are unaffected — the control plane reads output
  -- paths off the wire, never reconstructs them.
  local sessions_root = nefor.fs and nefor.fs.sessions_root and nefor.fs.sessions_root()
  local function capture_output(node_id, output, arrival_ordinal)
    if not persistence then return end
    return persistence.capture(sessions_root,
      {
        run_id = ctx.run_id,
        run_name = ctx.run_id,
        session_id = ctx.session_id,
        node_id = node_id,
      },
      output, arrival_ordinal)
  end

  local function persist_captured_output(captured, arrival_ordinal, atomic)
    if not captured then return end
    local persisted, reason = persistence.persist_captured(captured, atomic)
    if type(persisted) ~= "table" or type(persisted.output_path) ~= "string" then return nil, reason end
    if arrival_ordinal >= ctx.last_output_ordinal then
      ctx.last_output_ordinal = arrival_ordinal
      ctx.last_output_path = persisted.output_path
    end
    return persisted
  end

  local function persist_output(node_id, output, arrival_ordinal)
    return persist_captured_output(capture_output(node_id, output, arrival_ordinal), arrival_ordinal)
  end

  local feedback_arrivals, feedback_writes = {}, {}
  local cohort_by_event = {}
  ctx.writer_receipt = function(body)
    local cohort = cohort_by_event[body.event_id]
    if cohort then cohort.written(body.event_id, body.sequence, body.opening_id) end
  end
  ctx.revoke_writer_opening = function()
    local pending = {}
    for _, cohort in pairs(cohort_by_event) do pending[cohort] = true end
    for cohort in pairs(pending) do cohort.revoke() end
  end
  local function artifact_outcome(ordinal, status, artifact)
    local arrival_id = feedback_arrivals[ordinal]
    if not arrival_id then return end
    feedback_arrivals[ordinal] = nil
    emit_event(graph_protocol.arrival_artifact {
      arrival_id = arrival_id, ordinal = ordinal, status = status,
      output_path = artifact and artifact.output_path or nil,
      output_relpath = artifact and artifact.output_relpath or nil,
    })
  end
  ctx.write_feedback_snapshot = function(captured, ordinal)
    local artifact, reason = persist_captured_output(captured, ordinal, true)
    if artifact then artifact_outcome(ordinal, "written", artifact); return "written", artifact end
    if reason == "already_exists" then artifact_outcome(ordinal, "collision"); return "terminal", "collision" end
    return "retry", reason or "write_failed"
  end
  ctx.pump_feedback = function()
    local pending = feedback_writes
    feedback_writes = {}
    for _, handle in ipairs(pending) do feedback_bank.fallback(ctx, handle) end
    return #pending > 0
  end
  ctx.flush_feedback = function(final)
    feedback_writes = {}
    local failures = feedback_bank.drain(ctx)
    if final then
      for ordinal in pairs(feedback_arrivals) do artifact_outcome(ordinal, "failed") end
    end
    if failures and #failures > 0 then log.warn("some original feedback artifacts could not be written") end
  end
  -- The sole terminal linearization point. Persistence and completion become
  -- visible together, and the accepted value remains latched after host take.
  local image_bindings = {}
  local function publish_completion(settlement)
    local artifact = settlement.artifact()
    local path = artifact and artifact.output_path or nil
    local completion = {
      output_path = path,
      persisted = path ~= nil,
      result = settlement.result,
      image_references = run_result.references(settlement.result, image_bindings),
    }
    settlement.completion = completion
    ctx.terminal_settlement = settlement
    ctx.run_complete = completion
    -- Keep the delivered graph result and its artifact intact. Only the
    -- additional terminal record can use the factory's status projection.
    local event = graph_protocol.run_complete {
      from = settlement.from,
      result = settlement.observation or completion.result,
      persisted = completion.persisted,
    }
    event.output_path = path
    emit_event(event)
  end

  local function settle_result(node_id, result, artifact, observation)
    if ctx.operation_error or ctx.operation_failed then return false end
    local accepted = ctx.terminal_settlement or ctx.pending_completion
    if accepted then
      emit_event(graph_protocol.terminal_settlement_ignored {
        from = node_id,
        accepted_from = accepted.from,
        reason = "already_settled",
      })
      return false
    end
    local settlement = {
      from = node_id,
      result = result,
      artifact = artifact,
      observation = observation,
    }
    if #ctx.operations > 0 or ctx.operation_draining or #ctx.operation_queue > 0 then
      ctx.pending_completion = settlement
    else
      publish_completion(settlement)
    end
    return true
  end

  ctx.settle_quiescent = function()
    if ctx.operation_failed then
      ctx.pending_completion = nil
      ctx.run_complete = nil
      return false
    end
    if ctx.pending_completion and not ctx.operation_draining and #ctx.operation_queue == 0 then
      local settlement = ctx.pending_completion
      ctx.pending_completion = nil
      publish_completion(settlement)
      return true
    end
    return false
  end

  -- Actor outputs share terminal and operation observation before routing
  -- performs per-actor persistence and lifecycle publication.
  local function observe_typed_output(endpoint, wire, output, collection_seq)
    if ctx.operation_failed or ctx.run_failed then return false end
    ctx.emission_seq = ctx.emission_seq + 1
    for _, operation in ipairs(ctx.operations) do
      local on = operation.on
      if on.endpoint.constructor == endpoint.constructor and on.endpoint.value.id == endpoint.value.id
          and on.wire == wire and nefor.semantic_type.accepts(on.type, output.semantic_type) then
        local value = output.semantic_value
        if value == nil then value = output.value end
        ctx.operation_queue[#ctx.operation_queue + 1] = {
          collection_seq=collection_seq,
          operation=operation, emission_seq=ctx.emission_seq,
          source={endpoint=plain_data.copy(endpoint),wire=wire}, value=plain_data.copy(value),
        }
      end
    end
    return true
  end

  -- Injected host bus seam. Routing already mints run-scoped capability ids.
  local function bus_emit(envelope)
    if type(envelope) == "table" then
      envelope.run_id = ctx.run_id
      nefor.emit(envelope)
    end
  end

  -- The registry is injected so the fold validates every modification's
  -- routes against factory-declared contracts at apply (inventory.lua,
  -- validate_routes) — a route no destination port accepts REJECTS the
  -- modification instead of warn-dropping at delivery.
  local inv = inventory.new({ log = log, registry = registry })

  -- Capability correlation ids are minted scope-prefixed (`r3/cap-7`) so two
  -- concurrent runs' requests stay distinct on the shared bus and an inbound
  -- tool.result dispatches to exactly one context (bus_response below tries
  -- each run; unique ids make at most one claim it).
  local cap_seq = 0
  local collection_seq = 0
  local function next_collection_seq()
    collection_seq = collection_seq + 1
    return collection_seq
  end
  local topo
  local function defer_feedback(sender, wire, output, arrival_source, ordinal)
    if not defer_stock_feedback or wire ~= "generic-tool.ToolHandle" then return end
    local opening = current_writer_opening
    if not opening or opening.session_id ~= ctx.session_id then return end
    local destination = feedback_persistence.stock_right_destination(topo, inv.get, ctx.operations, sender, arrival_source.type_id)
    local results = output.value and output.value.results
    if not destination or type(results) ~= "table" or #results == 0 or #results > 32 then return end
    local raw = {}
    for i, result in ipairs(results) do
      if type(result) ~= "table" or result.error ~= nil or type(result.output) ~= "string" then return end
      raw[i] = { id = result.id, name = result.name, output = result.output }
    end
    local captured = capture_output(sender, output, ordinal)
    if not captured then return end
    local handle = feedback_bank.hold(ctx, ordinal, captured)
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
        if feedback_bank.discard_accepted(ctx, handle) then feedback_arrivals[ordinal] = nil end
      end)
      writer_cohort.revoke = handoff.fallback
      for _, id in ipairs(event_ids) do cohort_by_event[id] = writer_cohort end
      local acceptance_observer = feedback_acceptance.new({ session_id = ctx.session_id, conversation_id = conversation_id,
        turn_id = turn_id, run_id = ctx.run_id, actor_id = destination }, expected,
        writer_cohort.exact_acceptance, handoff.fallback, writer_cohort.canonical)
      if acceptance_observer then
        -- Keep abort registration through the manager-to-writer interval.
        -- The acceptance observer itself is already done in that interval.
        cancel_watch = ctx.compaction.watch_feedback(destination, event_ids, acceptance_observer.observe, handoff.fallback, true)
      end
      if not cancel_watch then
        handoff.fallback(); return
      end
      handoff.claimed, raw = true, nil
    end
    return handoff
  end

  local router
  local function publish_synthetic_result(actor, result, wire, descriptor, type_id, constructor_id, payload, observation)
    local artifact, arrival_id = router:synthesize_result(actor, wire, descriptor, type_id, constructor_id, payload, observation)
    result.arrival_id = arrival_id
    return artifact
  end

  local function settle_synthetic_result(result, transformed)
    return settle_result("mag.result", result, function()
      transformed.payload.kind = result.kind
      return publish_synthetic_result("mag.result", result, result.kind,
        transformed.type, transformed.type_id, result.constructor_id, transformed.payload, transformed.observation)
    end, transformed.observation)
  end

  router = routing.new({
    inventory = inv,
    registry = registry,
    log = log,
    bus_emit = bus_emit,
    invocation_provenance = function(actor_id, capability_id, request)
      local provenance = {
        session_id = ctx.session_id,
        run_id = ctx.run_id,
        run_scope = ctx.scope,
        actor_id = actor_id,
        model_actor_id = ctx.conversation_peers[actor_id] or actor_id,
        capability_id = capability_id,
        principal = ctx.principal,
        conversation_id = ctx.actor_conversations[actor_id],
        root_conversation_id = ctx.conversation_id,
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
    end,
    record_image_binding = function(occurrence, binding) image_bindings[occurrence] = binding end,
    events = emit_event,
    persist_output = persist_output,
    defer_feedback = defer_feedback,
    settle_result = function(actor, result, persisted_result)
      local record = inv.get(actor)
      local input = record and record.input
      return settle_result(actor, result, function()
        local output = persisted_result or result
        if not input or type(output) ~= "table" then return end
        return publish_synthetic_result(actor, result, output.kind or "out", input.type, input.type_id,
          output.constructor_id or input.type_id, output)
      end)
    end,
    observe_output = function(actor, wire, output, arrival, persist_occurrence)
      if not host_ports.observe(ctx, actor, output, bus_emit) then return false end
      local accepted = observe_typed_output({constructor="ActorEndpoint",value={id=actor}}, wire, output, arrival.collection_seq)
      if accepted == false then return false end
      return true, topo:observe_result({constructor="ActorEndpoint",value={id=actor}}, wire, arrival,
        function(result, transformed)
          local artifact = persist_occurrence()
          -- Settlement can notify immediately, before route_output resumes.
          router:publish_arrival(arrival)
          if transformed then
            settle_synthetic_result(result, transformed)
          else
            settle_result(actor, result, function() return artifact end, arrival.observation)
          end
        end)
    end,
    transform_route = function(actor, wire, arrival)
      if arrival.discard_tool_batch then
        for _, operation in ipairs(ctx.operations) do
          if operation.on.endpoint.value.id == actor and operation.on.wire == wire then
            arrival.discard_tool_batch = nil
            break
          end
        end
      end
      topo:route(actor, wire, arrival)
    end,
    output_port = function(actor, wire) return topo:output_port(actor, wire) end,
    -- Host clock for the busy-window stamps (mag.actor_idle's busy_ms).
    -- nil-safe: routing falls back to a zero clock where the host surface
    -- lacks now_ms (the bare-VM test stub).
    now_ms = nefor.now_ms,
    gen_id = function()
      cap_seq = cap_seq + 1
      return scope .. "/cap-" .. tostring(cap_seq)
    end,
  })

  topo = Topology.new({
    inventory = inv,
    semantic = assert(nefor.semantic_type),
    dispatch = function(_, id, _, arrival) router:deliver(id, arrival) end,
    settle_result = settle_result,
  })

  ctx.bootstrap_result = function() topo:bootstrap_result(settle_synthetic_result) end

  -- Break the construction-order cycle (the hooks need the router, which needs
  -- the inventory): the kill hook first hands the dying instance its final kill
  -- message (dispatch_kill runs handle_kill; its abort envelopes take the
  -- raw-emit path to the bus) and THEN drops the router's firing slots +
  -- correlations (forget). The order is load-bearing — emit-before-forget — so
  -- a dying actor's provider-cancel reaches the bus while it is still bound. A
  -- kill before construction finds no instance: the spec drops, no courtesy
  -- delivery. The deliver hook routes live-target sends into routing's firing
  -- machines.
  inv.set_on_kill(function(id)
    router:dispatch_kill(id)
    if ctx.compaction then ctx.compaction.detach_owner(id) end
    router:forget(id)
  end)

  -- Lazy-construction hook (routing.lua construct_instance): builds the
  -- instance via the registry at the actor's FIRST satisfied input contract —
  -- never at apply. `deps` carries kernel-injected capabilities
  -- (actor-model.md). A failure return escalates inside routing (mag.run_failed).
  ctx.compaction = compaction_broker.new({
    scope = ctx.scope,
    observer_failed = function() log.warn("private feedback receipt observer failed") end,
    writer_evidence = function(row)
      local opening = current_writer_opening
      if opening and row.opening_id == opening.opening_id and row.session_id == opening.session_id
          and ctx.session_id == row.session_id then ctx.writer_receipt(row) end
    end,
    emit = function(body)
      body.run_id = ctx.run_id
      nefor.emit(body)
    end,
    live = function(id)
      local record = inv.get(id)
      return record ~= nil and record.state ~= "dead"
    end,
    complete = function(id, completion) router:apply_completion(id, completion) end,
  })
  router:set_construct(function(record)
    local emit = router:emitter(record.id)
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
        local snapshot = ctx.model_snapshot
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
      and ctx.actor_conversations[conversation_peer] or nil
    if conversation_peer and peer_conversation_id == nil then
      return nil, "conversation peer " .. string.format("%q", conversation_peer)
        .. " must be constructed before " .. string.format("%q", record.id)
    end
    local actor_conversation_id = (actor_params.root_conversation == true and ctx.conversation_id)
      or explicit_conversation_id or peer_conversation_id
      or tostring(ctx.conversation_id) .. "/turns/" .. tostring(ctx.run_id)
        .. "/actors/" .. tostring(record.id)
    ctx.actor_conversations[record.id] = actor_conversation_id
    ctx.conversation_peers[record.id] = conversation_peer
    local is_root_conversation = actor_conversation_id == ctx.conversation_id
    -- Tool dispatch shares model identity, but only provider actors consume policy.
    if has_model_context(record.factory) and record.factory ~= "nefor.factory.run-tool"
        and record.factory ~= "run-tool" then
      local raw_policy = actor_params.compaction_policy
      if is_root_conversation and ctx.model_snapshot ~= nil then
        raw_policy = ctx.model_snapshot.compaction_policy
      end
      local policy, policy_error = compaction_policy.lower(raw_policy)
      if policy == nil then return nil, policy_error end
      actor_params.compaction_policy = compaction_policy.raw(policy)
    end
    local explicit_turn_id = type(actor_params.turn_id) == "string"
        and actor_params.turn_id ~= "" and actor_params.turn_id or nil
    local actor_turn_id = explicit_turn_id
      or (is_root_conversation and ctx.run_id or (ctx.run_id .. "/" .. tostring(record.id)))
    local outputs = {}
    for _, endpoint in ipairs(record.outputs or {}) do outputs[endpoint.wire] = true end
    local deps = {
      outputs = outputs,
      next_collection_seq = next_collection_seq,
      operation_collection_seq = inv.take_operation_collection_seq(record.id),
      compaction = ctx.compaction.facet(record.id),
      conversation = {
        id = actor_conversation_id,
        root_id = ctx.conversation_id,
        is_root = is_root_conversation,
        turn_id = actor_turn_id,
        provenance = {
          session_id = ctx.session_id,
          run_id = ctx.run_id,
          root_conversation_id = ctx.conversation_id,
          actor_id = record.id,
          factory = record.factory,
        },
        emit = function(fact)
          ctx.compaction.emit(fact)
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
      emit_event(event)
      return true
    end
    if record.factory == "run-tool" or record.factory == "nefor.factory.run-tool" then
      deps.unused_tool_handle = function()
        local wire = "generic-tool.ToolHandle"
        if topo:output_port(record.id, wire) then return false end
        for _, operation in ipairs(ctx.operations) do
          local on = operation.on
          if on.endpoint.value.id == record.id and on.wire == wire then return false end
        end
        return true
      end
      deps.persist_tool_slot = function(firing_id, index, output)
        -- The embedded kernel can run without a filesystem-backed session.
        if persistence and type(sessions_root) == "string" and sessions_root ~= "" then
          return persistence.persist_tool_slot(sessions_root, ctx.session_id, ctx.run_id, firing_id, index, output)
        end
      end
    end
    return registry:construct(record.factory, record.id, actor_params, emit, deps)
  end)
  inv.set_deliver(function(to, from, content, message)
    message = message or { content = content }
    router:deliver_initial(to, from, message)
  end)

  -- Observability: the observer wraps apply, deriving lifecycle events and one
  -- ordered modification-log entry from the fold boundary (observer.lua). The
  -- inventory itself stays pure; this is the composition layer.
  local mlog = modlog.new({ persist = persist_modlog_entry })
  local obs = observer.new({ inventory = inv, emit_event = emit_event, modlog = mlog })

  ctx.inventory = inv
  ctx.router = router
  ctx.topology = topo
  ctx.drain_topology = function()
    local ok, err = topo:drain()
    if not ok then
      ctx.pending_completion, ctx.run_complete = nil, nil
      emit_event(graph_protocol.run_failed { failure = "topology", error = tostring(err), from = "mag.topology" })
    end
    return ok, err
  end
  ctx.modlog = mlog
  ctx.observer = obs
  ctx.drain_operations = function()
    if ctx.operation_draining or ctx.operation_failed then return not ctx.operation_failed end
    ctx.operation_draining = true
    while not ctx.operation_failed and #ctx.operation_queue > 0 do
      local trigger = table.remove(ctx.operation_queue, 1)
      local materialized, delta, materialize_error = pcall(operations.materialize, trigger.operation, trigger.value)
      if not materialized then materialize_error, delta = delta, nil end
      if not delta then
        ctx.operation_error = string.format("operation %q materialization failed: %s",
          trigger.operation.id, tostring(materialize_error))
      else
        local outcome = apply_typed_delta(ctx, delta, trigger.collection_seq)
        if not outcome.ok then
          ctx.operation_error = string.format("operation %q delta rejected: %s",
            trigger.operation.id, tostring(outcome.error or "unknown rejection"))
        end
      end
      if ctx.operation_error then
        ctx.operation_failed = true
        ctx.operation_queue = {}
        ctx.pending_completion = nil
        ctx.run_complete = nil
        ctx.run_failed = { error = ctx.operation_error, failure = "operation", from = "mag.operation" }
      end
    end
    ctx.operation_draining = false
    ctx.settle_quiescent()
    return not ctx.operation_failed
  end
  -- Exposed so init-level control ops (interrupt_run) can emit run-scoped
  -- lifecycle events through the same run_id-stamping sink the observer uses.
  ctx.emit_event = emit_event
  ctx.stamp_event = stamp_event
  return ctx
end

-- Tear one run context down: kill every live id through the fold — kill
-- handlers run, so a mid-flight llm's provider-cancel envelope reaches the
-- bus and the routing layer forgets per-id state — then drop the context.
-- Dropping is the whole "reset": the next run gets a fresh context, i.e. a
-- fold starting from NullGraph, so ids are freely reusable across runs.
--
-- `reason` names WHY the teardown happens and rides every `mag.actor_killed`
-- the reap emits (observer.lua) — "run_complete" / "run_failed" / "killed" /
-- "reaped" — so consumers can tell a completed run's bookkeeping sweep from a
-- real termination. Mechanics are identical for all reasons.
local function reap_run(run_id, reason)
  local ctx = runs[run_id]
  if not ctx then
    return false
  end
  local leftovers = {}
  for id, record in ctx.inventory.pairs() do
    if record.state == "alive" then
      leftovers[#leftovers + 1] = id
    end
  end
  if #leftovers > 0 then
    table.sort(leftovers)
    ctx.observer:apply({ kills = leftovers }, { kill_reason = reason })
  end
  ctx.flush_feedback(true)
  feedback_bank.abandon(ctx)
  ctx.topology:clear()
  runs[run_id] = nil
  return true
end

local function context_of(run_id)
  local ctx = runs[run_id]
  if ctx then
    return ctx
  end
  return nil, string.format("unknown run '%s' (not begun, or already ended)", tostring(run_id))
end

local function preflight_topology(modification)
  local inv = inventory.new({registry=registry})
  local topo = Topology.new({inventory=inv,semantic=nefor.semantic_type,
    dispatch=function() end,settle_result=function() return true end})
  local state, err = topo:preflight(modification)
  if not state then return nil, err end
  local prepared = plain_data.copy(modification)
  topo:install(prepared,state)
  prepared.routes,prepared.messages=nil,{}
  local result=inv.apply(prepared)
  if not result.ok then return nil,result.error end
  return true
end

local function logical_path_key(path)
  local parts = {}
  for _, name in ipairs(path) do
    parts[#parts + 1] = tostring(#name) .. ":" .. name
  end
  return table.concat(parts, "/")
end

local function validate_logical_nodes(ctx, modification)
  local nodes = modification and modification.nodes
  if nodes == nil then return true end
  if type(nodes) ~= "table" then return nil, "nodes must be a list" end

  local actors = {}
  for _, actor in ipairs(modification.actors or {}) do
    if type(actor) == "table" and type(actor.id) == "string" then actors[actor.id] = 0 end
  end
  local paths = {}
  for key in pairs(ctx.logical_paths or {}) do paths[key] = true end
  for index, node in ipairs(nodes) do
    if type(node) ~= "table" or type(node.path) ~= "table" or #node.path == 0
        or type(node.members) ~= "table" then
      return nil, string.format("nodes[%d] needs a non-empty path and members list", index)
    end
    for segment_index, name in ipairs(node.path) do
      if type(name) ~= "string" or name == "" then
        return nil, string.format("nodes[%d].path[%d] must be a non-empty string",
          index, segment_index)
      end
    end
    local key = logical_path_key(node.path)
    if paths[key] then
      return nil, "duplicate logical node path " .. table.concat(node.path, "/")
    end
    paths[key] = true
    for member_index, actor_id in ipairs(node.members) do
      if type(actor_id) ~= "string" or actor_id == "" then
        return nil, string.format("nodes[%d].members[%d] must be a non-empty string",
          index, member_index)
      elseif (ctx.logical_actors or {})[actor_id] then
        return nil, string.format("actor %q already belongs to logical node %s",
          actor_id, table.concat(ctx.logical_actors[actor_id], "/"))
      elseif actors[actor_id] == nil then
        return nil, string.format("logical node %s references unknown actor %q",
          table.concat(node.path, "/"), tostring(actor_id))
      end
      actors[actor_id] = actors[actor_id] + 1
      if actors[actor_id] > 1 then
        return nil, string.format("actor %q belongs to more than one logical node", actor_id)
      end
    end
  end
  for actor_id, owners in pairs(actors) do
    if owners == 0 then
      return nil, string.format("actor %q has no logical node", actor_id)
    end
  end
  for _, node in ipairs(nodes) do
    if #node.path > 1 then
      local parent = {}
      for index = 1, #node.path - 1 do parent[index] = node.path[index] end
      if not paths[logical_path_key(parent)] then
        return nil, "logical node parent is missing for " .. table.concat(node.path, "/")
      end
    end
  end
  return true
end

apply_with_logical_nodes = function(ctx, modification, opts)
  local valid, validation_error = validate_logical_nodes(ctx, modification)
  if not valid then
    local rejected = { ok = false, error = validation_error }
    return ctx.observer:observe(
      modification or {}, ctx.observer:snapshot(modification or {}), rejected, opts)
  end
  local topology_modification = plain_data.copy(modification)
  local prospective, topology_error = ctx.topology:preflight(topology_modification)
  if not prospective then
    local rejected = {ok=false,error=topology_error}
    return ctx.observer:observe(modification or {},ctx.observer:snapshot(modification or {}),rejected,opts)
  end
  local snapshot = ctx.topology:snapshot()
  ctx.topology:install(topology_modification, prospective)
  local actor_modification = plain_data.copy(modification)
  actor_modification.routes, actor_modification.messages = nil, nil
  local apply_opts = {}
  for key, value in pairs(opts or {}) do apply_opts[key] = value end
  apply_opts.before_execute = function()
    ctx.observer:nodes_declared(modification.nodes)
    if opts and opts.before_execute then opts.before_execute() end
  end
  local result = ctx.observer:apply(actor_modification, apply_opts)
  if not result.ok then ctx.topology:restore(snapshot); return result end
  for _, message in ipairs(topology_modification.messages or {}) do ctx.topology:initial(message) end
  for _, node in ipairs(modification.nodes or {}) do
    ctx.logical_paths[logical_path_key(node.path)] = true
    for _, actor_id in ipairs(node.members or {}) do ctx.logical_actors[actor_id] = node.path end
  end
  return result
end

apply_typed_delta = function(ctx, mod, collection_seq)
  if type(mod) ~= "table" then
    return { ok = false, error = "a typed run requires a delta object" }
  end
  if mod.result ~= nil then
    return { ok = false, error = "a delta cannot define or replace the result boundary" }
  end
  if type(mod.types) ~= "table" then
    return { ok = false, error = "a typed run requires delta semantic declarations" }
  end
  local semantic_host = nefor and nefor.semantic_type
  local declarations_ok, declarations_result = pcall(
    semantic_host and semantic_host.validate_declarations, mod.types)
  if not declarations_ok or declarations_result ~= true then
    return { ok = false, error = "delta semantic declarations are invalid: "
      .. tostring(declarations_result) }
  end
  local function declared(descriptor, id)
    if type(descriptor) ~= "table" or type(id) ~= "string" or mod.types[id] == nil then return false end
    local ok, actual = pcall(semantic_host.id, descriptor)
    return ok and actual == id
  end
  for _, message in ipairs(mod.messages or {}) do
    if not declared(message.semantic_type, message.semantic_type_id)
        or not declared(message.to and message.to.type, message.to and message.to.type_id) then
      return {ok=false,error="message requires delta semantic declarations"}
    end
  end
  local prepared = plain_data.copy(mod)
  local index_sequences = {}
  for _, spec in ipairs(prepared.actors or {}) do
    if host_ports.is_port(spec) or (ctx.host_ports and ctx.host_ports.members[spec.id]) then
      return {ok=false,error="host ports must be declared in the initial program and cannot be replaced"}
    end
    spec.semantic_strict = true
    if spec.factory == "nefor.factory.dynamic-index" or spec.factory == "dynamic-index" then
      index_sequences[spec.id] = collection_seq
    end
  end
  return apply_with_logical_nodes(ctx, prepared, {
    index_sequences = index_sequences,
    before_execute = function()
      ctx.router:register_type_declarations(prepared.types)
    end,
  })
end

nefor.log("mag-kernel ready")

return {
  name = "mag-kernel",

  -- Begin a run: create its context, then emit mag.run_started before the
  -- first modification. Run identity is injected, never ambient. Returns { ok = true, reaped = {...} } or
  -- { ok = false, error } — a duplicate live run_id rejects (the id is the
  -- context key and the reply correlation; two runs may not share it).
  --
  -- Session-boundary reaping: the engine and this long-lived kernel outlive
  -- TUI sessions, so a run context whose run never terminated in a PREVIOUS
  -- session would leak actors forever. Beginning a run under a new session_id
  -- reaps every live context from a different session — the per-run analogue
  -- of the old global kill-sweep, scoped so concurrent runs of the CURRENT
  -- session are never touched. Reaped run_ids are returned so the host can
  -- fail their still-pending execute replies.
  begin_run = function(meta)
    meta = meta or {}
    if type(meta.run_id) ~= "string" or meta.run_id == "" then
      return { ok = false, error = "begin_run requires a string run_id" }
    end
    if runs[meta.run_id] then
      return { ok = false, error = string.format("run '%s' is already live", meta.run_id) }
    end
    local stale = {}
    for run_id, ctx in pairs(runs) do
      if ctx.session_id ~= meta.session_id then
        stale[#stale + 1] = run_id
      end
    end
    table.sort(stale)
    for _, run_id in ipairs(stale) do
      reap_run(run_id, "reaped")
    end
    local ctx = new_run_context(meta)
    runs[meta.run_id] = ctx
    -- The scope token rides run_started so the run's spawner can bind
    -- prefix-scoped wire ids (chat handles, correlation ids) to this run
    -- without parsing them (observer.lua run_started).
    ctx.observer:run_started({
      run_id = ctx.run_id,
      parent_run_id = ctx.parent_run_id,
      run_name = ctx.run_name,
      session_id = ctx.session_id,
      scope = ctx.scope,
      principal = ctx.principal,
    })
    return { ok = true, reaped = stale }
  end,

  -- Validate the complete immutable program before a run exists. This is also
  -- used by mag.load, so an artifact remains executable after its compiler
  -- source has been discarded.
  preflight_program = function(initial, program_operations, execution, binding)
    local checked, err = operations.preflight(initial, program_operations or {}, registry)
    if not checked then return { ok = false, error = err } end
    local logical_ok, logical_error = validate_logical_nodes({logical_paths={},logical_actors={}}, initial)
    if not logical_ok then return {ok=false,error=logical_error} end
    local valid, topology_error = preflight_topology(initial)
    if not valid then return {ok=false,error=topology_error} end
    local ports, port_error = host_ports.compile(initial.actors)
    if not ports then return {ok=false,error=port_error} end
    if execution then
      local bound, binding_error = host_ports.bind(ports, binding)
      if not bound then return {ok=false,error=binding_error} end
    end
    return { ok = true }
  end,

  -- Start a run's program: apply its initial modification through that run's
  -- fold. Spawns register specs, initial messages deliver immediately
  -- (registration already put every route and input contract in place), and
  -- each actor constructs lazily at its first satisfied input contract
  -- (docs/ir.md, Running a program). Applied through the observer-wrapped
  -- apply, so modification #0 is recorded in the run's modlog and its
  -- lifecycle events fire. The context is fresh from begin_run — starting IS
  -- starting from NullGraph; no sweep, and a run starting mid-another-run
  -- touches nothing outside its own context. Returns the fold's verbatim
  -- { ok = true } | { ok = false, error = "..." }.
  start = function(run_id, mod, program_operations, binding)
    local ctx, err = context_of(run_id)
    if not ctx then
      return { ok = false, error = err }
    end
    local checked, operation_error = operations.preflight(mod, program_operations or {}, registry)
    if not checked then return { ok = false, error = operation_error } end
    local ports, port_error = host_ports.compile(mod.actors)
    if not ports then return {ok=false,error=port_error} end
    local bound, binding_error = host_ports.bind(ports, binding)
    if not bound then return {ok=false,error=binding_error} end
    ctx.host_ports = ports
    ctx.operations = checked
    local boundary = mod and mod.result and mod.result.from
    if type(boundary) ~= "table" or type(boundary.type) ~= "table"
        or type(boundary.type_id) ~= "string" or type(boundary.leaves) ~= "table"
        or type(boundary.through) ~= "table"
        or nefor.semantic_type.id(boundary.type) ~= boundary.type_id then
      return { ok = false, error = "initial artifact needs a typed StoredBoundary result.from" }
    end
    local typed_artifact = type(mod.types) == "table" and next(mod.types) ~= nil
    ctx.semantic_strict = typed_artifact
    ctx.result_boundary = plain_data.copy(boundary)
    ctx.topology:set_result(boundary)
    if typed_artifact then ctx.router:register_type_declarations(mod.types) end
    local modification = {}
    for key, value in pairs(mod) do
      if key ~= "result" and (typed_artifact or key ~= "types") then
        modification[key] = value
      end
    end
    if typed_artifact then
      for _, spec in ipairs(modification.actors or {}) do
        spec.semantic_strict = true
      end
    end
    local outcome = apply_with_logical_nodes(ctx, modification)
    if outcome.ok then
      ctx.bootstrap_result()
      ctx.drain_operations()
    end
    return outcome
  end,

  host_input = function(run_id, session_id, binding, port, packet)
    local ctx, err = context_of(run_id)
    if not ctx then return {ok=false,error=err} end
    return host_ports.deliver(ctx, session_id, binding, port, packet)
  end,

  -- Apply one graph modification through a run's fold. Strictly serialized
  -- within the run — one call, one modification (docs/ir.md).
  apply = function(run_id, mod)
    local ctx, err = context_of(run_id)
    if not ctx then
      return { ok = false, error = err }
    end
    local outcome = apply_typed_delta(ctx, mod)
    if outcome.ok then ctx.drain_topology(); ctx.drain_operations(); ctx.drain_topology() end
    return outcome
  end,


  -- Drain one actor gracefully within a run (actor-model.md, Signals: drain /
  -- SIGTERM): calls its handle_drain where declared. This is the graceful path
  -- and is never auto-invoked from kill; removal, when it comes, is a separate
  -- kill in a modification. Returns true when a drain handler ran.
  drain = function(run_id, id)
    local ctx = runs[run_id]
    if not ctx then
      return false
    end
    local handled = ctx.router:drain(id)
    if handled then ctx.drain_topology(); ctx.drain_operations(); ctx.drain_topology() end
    return handled
  end,

  steer_run = function(run_id, id, message)
    local ctx = runs[run_id]
    if not ctx then return false end
    return ctx.router:steer(id, message)
  end,

  resume_actor = function(run_id, id, message)
    local ctx = runs[run_id]
    if not ctx then return false end
    local record = ctx.inventory.get(id)
    if not record or record.state ~= "alive" then return false end
    ctx.router:activate(id, {
      messages = { { from = "mag.owner-result", message = message } },
    })
    ctx.drain_topology(); ctx.drain_operations(); ctx.drain_topology()
    return true
  end,

  -- Interrupt a live run's in-flight work. Two shapes, selected by `terminate`:
  --
  -- GRACEFUL (`terminate` falsy — the lead's OWN turn): settle every in-flight
  -- capability correlation as a failed reply "interrupted by user" and emit a
  -- `tool.cancel` for each so the real work stops (routing.lua interrupt); the
  -- failure routes through the normal tool-failure path (run-tool → tool-result
  -- → llm re-fire), so the run STAYS ALIVE and winds down to a real final
  -- answer — the no-amnesia path. The host does not end the run; it settles on
  -- its own completion. Returns { ok = true, interrupted = <count> }.
  -- Terminating sub-runs bypass this graceful path: the Rust runtime reaps
  -- their actors directly, and actor teardown owns exactly one cancellation
  -- per open correlation before the failed run result.
  interrupt_run = function(run_id, failure)
    local ctx, err = context_of(run_id)
    if not ctx then
      return { ok = false, error = err }
    end
    ctx.compaction.interrupt(failure)
    local settled = ctx.router:interrupt(failure)
    ctx.drain_topology(); ctx.drain_operations(); ctx.drain_topology()
    -- Observable interrupt marker for the panel/transcript (run_id-stamped by
    -- the sink). Not a kill: no actor_killed, the run continues.
    ctx.emit_event(graph_protocol.run_interrupted {
      interrupted = settled,
    })
    return { ok = true, interrupted = settled }
  end,

  -- End a run: reap its live actors through the fold (kill handlers run —
  -- abort/cancel envelopes reach the bus) and drop the context. The host calls
  -- this once the run settled (complete / failed); killing a run outright is
  -- the same call. `reason` stamps the teardown's `mag.actor_killed` events
  -- ("run_complete" / "run_failed" / "killed"); absent, the teardown is an
  -- outright kill. Returns true when a context existed.
  fail_output = function(run_id)
    local ctx = runs[run_id]
    if not ctx then return false end
    ctx.output_failed = true
    return true
  end,

  output_evidence = function(run_id)
    local ctx = runs[run_id]
    if ctx then ctx.flush_feedback() end
    return ctx and ctx.last_output_path or nil
  end,

  output_failed = function(run_id)
    local ctx = runs[run_id]
    return ctx ~= nil and ctx.output_failed == true
  end,

  end_run = function(run_id, reason)
    return reap_run(run_id, reason or "killed")
  end,

  -- The registered factory names — the control plane validates reasoner/factory
  -- types against this instead of a hand-synced allowlist. Source of truth is
  -- the registry (registry.lua).
  registry_names = function()
    return registry:names()
  end,

  -- Plain-data factory contracts supplied to MAG compilation as immutable
  -- input. Qualified identity is the authored/lowered name; implementation is
  -- retained only so the runtime can bind it to the registered constructor.
  registry_contracts = function(array_mt)
    return registry:contracts(array_mt)
  end,
  -- What each factory's nodes mean for approval (node-approval.lua).
  registry_approvals = function() return registry:approvals() end,

  -- Take a run's run-complete signal (one-shot; cleared on read). The host
  -- polls this after driving the fold to settle the execute reply with the
  -- sink's output PATH. Returns nil until the run signals completion.
  take_run_complete = function(run_id)
    local ctx = runs[run_id]
    if not ctx then
      return nil
    end
    if ctx.run_complete_taken then return nil end
    local rc = ctx.run_complete
    if rc then ctx.run_complete_taken = true end
    return rc
  end,

  -- Take a run's unhandled-failure signal (one-shot; cleared on read). Set
  -- when a failed completion's tag routes nowhere (routing.lua
  -- apply_completion → mag.run_failed). The host fails the run with the
  -- carried error detail. Returns nil while no failure escalated.
  take_run_failed = function(run_id)
    local ctx = runs[run_id]
    if not ctx then
      return nil
    end
    local rf = ctx.run_failed
    ctx.run_failed = nil
    return rf
  end,

  pump_commands = function()
    for _, ctx in pairs(runs) do
      ctx.compaction.pump()
      ctx.drain_topology(); ctx.drain_operations(); ctx.drain_topology()
    end
  end,

  pump_feedback_artifacts = function()
    local any = false
    for _, ctx in pairs(runs) do if ctx.pump_feedback() then any = true end end
    return any
  end,

  canonical_event = function(from, body)
    if body.kind == "sessions.session_start" or body.kind == "sessions.session_end" then
      if not defer_stock_feedback or from ~= "sessions" or body.replay == true then return {} end
      local prior = current_writer_opening
      if body.kind == "sessions.session_end" and (not prior or prior.session_id ~= body.session_id) then return {} end
      local opening_id = body.kind == "sessions.session_start" and body.writer_opening_id
      if prior and prior.opening_id == opening_id and prior.session_id == body.session_id then return {} end
      for _, ctx in pairs(runs) do ctx.revoke_writer_opening() end
      current_writer_opening = nil
      if type(opening_id) == "string" and opening_id ~= "" and type(body.session_id) == "string" and body.session_id ~= "" then
        current_writer_opening = { session_id = body.session_id, opening_id = opening_id }
      end
      return {}
    end
    local claimed = {}
    for run_id, ctx in pairs(runs) do
      if ctx.compaction.event(from, body) then claimed[#claimed + 1] = run_id end
    end
    return claimed
  end,

  bus_observation = function(observation)
    for run_id, ctx in pairs(runs) do
      if ctx.router:bus_observation(observation) then return run_id end
    end
    return nil
  end,

  -- Deliver a correlated capability response (tool.result-shaped:
  -- { id, result | error }) back to the requesting actor. Correlation ids are
  -- scope-prefixed and kernel-unique, so trying each live run finds at most
  -- one owner; the owning run's id is returned (nil when the id is not ours —
  -- another consumer's reply on the broadcast bus). The host uses the return
  -- to settle exactly the run the response advanced.
  bus_response = function(response)
    for run_id, ctx in pairs(runs) do
      local correlated, write_slot_accepted = ctx.router:bus_response(response)
      if correlated then
        ctx.drain_topology(); ctx.drain_operations(); ctx.drain_topology()
        return run_id, write_slot_accepted == true
      end
    end
    return nil
  end,

  record_prepared_write = function(id, output)
    for _, ctx in pairs(runs) do
      local event = ctx.router:record_prepared_write(id, output)
      if event then return ctx.stamp_event(event) end
    end
    return nil
  end,

  bus_deferred_reply = function(reply)
    for run_id, ctx in pairs(runs) do
      if ctx.router:bus_deferred_reply(reply) then
        ctx.drain_topology(); ctx.drain_operations(); ctx.drain_topology()
        return run_id
      end
    end
    if reply.disposition == "deliver" then
      nefor.emit(graph_protocol.deferred_reply_received { id = reply.id, accepted = false })
    end
  end,

  -- The live run ids, sorted (host/tests iteration).
  run_ids = function()
    local ids = {}
    for run_id in pairs(runs) do
      ids[#ids + 1] = run_id
    end
    table.sort(ids)
    return ids
  end,

  -- Read-only introspection for the host / tests, per run.
  state_of = function(run_id, id)
    local ctx = runs[run_id]
    if not ctx then
      return "never-existed"
    end
    return ctx.inventory.state_of(id)
  end,
  actor = function(run_id, id)
    local ctx = runs[run_id]
    if not ctx then
      return nil
    end
    return ctx.inventory.get(id)
  end,

  -- A run's whole context — inventory, router, observer, modlog ("the
  -- modification log is the run"; docs/ir.md), scope token — for tests and
  -- host wiring that need more than the seams above. nil once the run ended.
  context = function(run_id)
    return runs[run_id]
  end,

  -- The shared factory registry (read-only after seeding).
  registry = registry,
}
