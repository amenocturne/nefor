-- Host the example agent lead's live MAG program and coordinate each admission
-- with conversation-manager's authoritative commit and delivery fence.

local actor_protocol = require("nefor.actor_protocol")
local agentic_loop_protocol = require("nefor.agentic_loop_protocol")
local ncp_protocol = require("nefor.ncp_protocol")
local graph_protocol = require("nefor.graph_protocol")
local tool_protocol = require("nefor.tool_protocol")
local conversation_protocol = require("nefor.conversation_protocol")
local chat_protocol = require("nefor.chat_protocol")
local session_protocol = require("nefor.session_protocol")
local json_decode = require("core.json_decode")
local json = nefor.json

local envelope        = require("core.envelope")
local ids             = require("core.ids")
local result_text     = require("nefor.mag_result_text")
local error_value     = require("nefor.error")
local evidence = require("libs.conversation-manager.image-evidence")
local replay = require("libs.sessions.replay")
local images = require("libs.conversation-manager.image-occurrences")
local conversation_projection = require("libs.agentic-loop.conversation_projection")
local model_snapshot_data = require("nefor.model_snapshot")
local mag_workspace = require("libs.mag-workspace")
local RequestLifecycle = require("libs.agentic-loop.request-lifecycle")

-- Request completion belongs to a conversation turn, not the graph hosting it.
local function turn_obligation_id(turn)
  return "turn:" .. turn.turn_id
end

local function invalid(message)
  return nil, { code = "invalid_agentic_loop_config", message = "agentic-loop: " .. message }
end

-- Keep the handlers and their storage in the same instance scope.
local function new(opts, test_hooks)
  local private_read_source = opts and opts.private_read_source
  if type(opts) ~= "table" then return invalid("options must be a table") end
  local current_session_id = opts.current_session_id
  if type(current_session_id) ~= "function" then
    return invalid("current_session_id must be a function")
  end
  if type(opts.cancel_workflow_request) ~= "function" then
    return invalid("cancel_workflow_request must be a function")
  end
  for _, key in ipairs({ "tool_gate", "login_message", "provider", "sessions_root" }) do
    if type(opts[key]) ~= "string" or opts[key] == "" then
      return invalid(key .. " must be a non-empty string")
    end
  end
  if type(opts.lead_program) ~= "table" then return invalid("lead_program must be a table") end
  for _, key in ipairs({ "source_dir", "entry" }) do
    if type(opts.lead_program[key]) ~= "string" or opts.lead_program[key] == "" then
      return invalid("lead_program." .. key .. " must be a non-empty string")
    end
  end
  local cancel_workflow_request = opts.cancel_workflow_request
  local M = {}
  local workspace_store
  local read_imported = opts.read_imported == true

  local active_session, startup_opening, pending_opening
  local state = {
    resume_id = opts.resume_id,
    -- The active model can change in response to chat.model.set.
    config = {
      provider         = opts.provider,
      model            = nil,
      reasoning_effort = nil,
      system           = nil,
      compose_context  = nil,
      resolve_model_snapshot = nil,
      resolve_provider_readiness = nil,
    },
    pending_model_selection = nil, ---@type table|nil { provider, model }

    -- The shipped lead program. `source_dir`/`entry` are composition-owned
    -- (new { lead_program = … }); the artifact is loaded once per
    -- session through the mag plugin and retained inline as an immutable envelope.
    lead_program = {
      source_dir = opts.lead_program.source_dir,
      entry      = opts.lead_program.entry,
      module_roots = nil, ---@type string[]|nil explicit ordered search roots
      artifact    = nil,   ---@type table|nil   retained compiled artifact
      load_id    = nil,   ---@type string|nil  in-flight mag.load request id
    },

    -- Read-only projection of conversation-manager's canonical recorded facts.
    -- The loop never folds its outbound append requests optimistically: the
    -- manager's recorded acknowledgement is the sole commit boundary.
    conversation = conversation_projection.new(),
    conversation_id = nil,
    pending_conversation_create = nil,
    pending_system_seed = nil,    ---@type table|nil
    pending_compaction = nil,     ---@type table|nil
    pending_context_request = nil,
    prepare_requested = false,
    ready_announced = false,
    context_error = nil,

    current_run_id = nil,         ---@type string|nil
    -- The in-flight turn; its identity changes on every Begin.
    current_turn   = nil,         ---@type table|nil
    arrival_sequence = 0,
    delivered_runs = {},
    delivery_paused = false,
    deferred_queue       = {},    ---@type table  queued relay texts { text }
    pending_user_inputs  = {},    ---@type table  queued submits while busy
    pending_steer        = nil,   ---@type table|nil delivery groups awaiting canonical receipts

    -- Observer registries. Public on_* setters append; producers fire via
    -- pcall so a bad observer doesn't break the chain.
    stream_observers       = {},  ---@type table
    reasoning_observers    = {},  ---@type table
    tool_start_observers   = {},  ---@type table
    tool_end_observers     = {},  ---@type table
  }

  local emit           = envelope.emit

  local format_deferred = result_text.format_deferred
  local request_lifecycle
  local fail_open_requests

  local function conversation_history()
    return state.conversation:history()
  end

  local function restoring_opening()
    return state.resume_id ~= nil
        or (state.pending_context_request ~= nil and state.pending_context_request.reason == "resume")
  end

  local function opening_blocks_work()
    return state.opening_failed or restoring_opening()
  end

  local function conversation_commit_pending()
    return restoring_opening() or state.pending_compaction ~= nil
        or state.pending_context_request ~= nil
  end

  request_lifecycle = RequestLifecycle.new({
    emit = function(body) emit(nil, body) end,
    blocked = function()
      return conversation_commit_pending() or state.pending_conversation_create ~= nil
        or state.pending_system_seed ~= nil
    end,
  })

  local function append_conversation_fact(fact)
    emit("conversation-manager", conversation_protocol.fact_append {
      fact = fact,
    })
  end

  local function model_snapshot()
    local snapshot = {
      provider = state.config.provider,
      model = state.config.model,
    }
    if type(state.config.reasoning_effort) == "string"
        and state.config.reasoning_effort ~= "" then
      snapshot.reasoning_effort = state.config.reasoning_effort
    end
    return snapshot
  end

  local function resolve_run_model_snapshot()
    local resolver = state.config.resolve_model_snapshot
    if resolver == nil then return nil, nil end
    local resolved, snapshot = pcall(resolver, model_snapshot())
    if not resolved then
      return nil, "model snapshot resolver failed: " .. tostring(snapshot)
    end
    local copy, snapshot_error = model_snapshot_data.copy(snapshot)
    if copy == nil then
      return nil, "invalid model snapshot: " .. tostring(snapshot_error)
    end
    return copy, nil
  end

  local function configuration_provenance()
    local snapshot = model_snapshot()
    snapshot.surface = "lead"
    return snapshot
  end

  local function ensure_conversation_id()
    local conversation_id = state.conversation_id
    if conversation_id ~= nil then return conversation_id end
    if opening_blocks_work() then return nil end
    conversation_id = "conversation-" .. envelope.uuid_lite()
    local event_id = "conversation-event-" .. envelope.uuid_lite()
    state.conversation_id = conversation_id
    state.pending_conversation_create = event_id
    append_conversation_fact({
      kind = "created",
      event_id = event_id,
      conversation_id = conversation_id,
      provenance = configuration_provenance(),
    })
    return conversation_id
  end

  local function conversation_ready()
    return state.conversation_id ~= nil
        and state.conversation:id() == state.conversation_id
        and state.pending_conversation_create == nil
        and state.pending_system_seed == nil
  end

  local classify = evidence.reader()
  local media = images.new(function(id) return state.conversation:folded(id) end)
  local historical = false

  local function loop_ready()
    if historical or state.opening_failed or state.context_error ~= nil
        or conversation_commit_pending() then return false end
    if state.conversation_id == nil then
      return state.pending_conversation_create == nil
    end
    return conversation_ready()
  end

  local function emit_ready_if_ready()
    if not state.prepare_requested or state.ready_announced or not loop_ready() then return false end
    state.ready_announced = true
    emit(nil, {
      kind = agentic_loop_protocol.ready.kind,
      session_id = current_session_id(),
      conversation_id = state.conversation_id,
    })
    return true
  end

  local function record_configuration()
    if not conversation_ready() then return end
    append_conversation_fact({
      kind = "provenance_updated",
      event_id = "conversation-event-" .. envelope.uuid_lite(),
      conversation_id = state.conversation_id,
      provenance = configuration_provenance(),
    })
  end

  local function request_context(reason)
    local resume = reason == "resume"
    if not resume and not conversation_ready() then return false end
    local request_id = "conversation-context-" .. envelope.uuid_lite()
    state.ready_announced = false
    state.context_error = nil
    state.pending_context_request = { id = request_id, reason = reason }
    emit("conversation-manager", conversation_protocol.context_request {
      request_id = request_id,
      scope = resume and "active_lead" or nil,
      -- Replay restores the conversation identity and metadata, not a provider
      -- request. Only the provider can select and admit its lowered context.
      view = "model",
      conversation_id = state.conversation_id,
    })
    return true
  end

  local function emit_runtime_state(kind, extra)
    extra = extra or {}
    extra.kind = kind
    emit(nil, extra)
  end

  local function emit_idle_state(reason, run_id)
    emit_runtime_state("agentic_loop.runtime_state", {
      state  = "idle",
      reason = reason,
      run_id = run_id,
    })
  end

  local function emit_idle_if_idle(run_id)
    if state.current_run_id ~= nil then return end
    if conversation_commit_pending() then return end
    if #state.deferred_queue > 0 then return end
    if #state.pending_user_inputs > 0 then return end
    emit_runtime_state("agentic_loop.idle", { run_id = run_id })
  end

  local function fire_observers(list, ...)
    for _, cb in ipairs(list) do pcall(cb, ...) end
  end

  -- ── ambient MAG context ───────────────────────────────────────────────

  -- The lead's prompt names its workspace. The path is derived, not created: the
  -- directory appears with the first source write.
  local function system_with_mag_context(base)
    local context = state.config.compose_context
    if type(context) ~= "function" then return base end
    local session_id = current_session_id()
    if type(session_id) ~= "string" or session_id == "" then return base end
    return context(base, { workspace = workspace_store.lead_workspace(session_id) })
  end

  -- Seed system content once into the append-only conversation. Provider actors
  -- reconstruct it through conversation-manager like every other message; neither
  -- MAG execution overlays nor provider invocation commands retain another copy.
  local function record_system_prompt(conversation_id)
    local base = (type(state.config.system) == "string" and #state.config.system > 0)
      and state.config.system or nil
    local system = system_with_mag_context(base)
    if type(system) ~= "string" or system == "" then return false end

    local message_id = conversation_id .. ":system"
    local completed_event_id = "conversation-event-" .. envelope.uuid_lite()
    state.pending_system_seed = {
      message_id = message_id,
      completed_event_id = completed_event_id,
    }
    append_conversation_fact({
      kind = "message_started",
      event_id = "conversation-event-" .. envelope.uuid_lite(),
      conversation_id = conversation_id,
      message_id = message_id,
      role = "system",
    })
    append_conversation_fact({
      kind = "content_chunk_appended",
      event_id = "conversation-event-" .. envelope.uuid_lite(),
      conversation_id = conversation_id,
      message_id = message_id,
      chunk = { kind = "text", data = system },
    })
    append_conversation_fact({
      kind = "message_completed",
      event_id = completed_event_id,
      conversation_id = conversation_id,
      message_id = message_id,
      completion = {},
    })
    return true
  end

  -- ── the lead program ──────────────────────────────────────────────────

  -- Resolve the ordered MAG module search path. Compositions may add their own
  -- libraries around Nefor's standard library; the historical config-owned
  -- root remains the exact default when no explicit roots were configured.
  local function lead_program_module_roots(source_dir)
    local configured = state.lead_program.module_roots
    if configured == nil then return { source_dir .. "/mag/lib" } end
    local roots = {}
    for i, root in ipairs(configured) do roots[i] = root end
    return roots
  end

  -- Deep-copy JSON-shaped data where event snapshots must not share tables.
  -- Decoded JSON
  -- arrays carry a private mlua metatable, which is the only distinction
  -- between an empty `[]` and `{}`; semantic type descriptors rely on it.
  local function deep_clone(value)
    if type(value) ~= "table" then return value end
    local out = {}
    for k, v in pairs(value) do out[k] = deep_clone(v) end
    if type(nefor.json.is_array) == "function" and nefor.json.is_array(value)
        and type(nefor.json.mark_array) == "function" then
      nefor.json.mark_array(out)
    end
    return out
  end

  local handle_lead_program_error

  -- Kick the lead program load handshake (idempotent while in flight). The
  -- mag.loaded reply returns the exact immutable program artifact and flushes queued submits.
  local function ensure_lead_program_loaded()
    if opening_blocks_work() then return end
    local p = state.lead_program
    if p.failed or p.artifact ~= nil or p.load_id ~= nil then return end
    p.load_id = "lead-turn-load-" .. envelope.uuid_lite()
    local source_dir = p.source_dir
    local module_roots = lead_program_module_roots(source_dir)
    local admitted, err = envelope.checked_emit("mag", mag_workspace.compile_request(p.load_id, source_dir, p.entry,
      module_roots, p.project_build))
    if not admitted then
      handle_lead_program_error({ in_reply_to = p.load_id, message = "Lead program load was not published: " .. tostring(err) })
      return
    end
    nefor.log.info("agentic-loop: loading lead program", {
      source_dir = source_dir, entry = p.entry,
    })
  end

  local flush_pending_user_inputs
  local steer_pending_inputs
  local settle_pending_steer
  local handle_execute_rejection

  local function release_lead_program()
    local p = state.lead_program
    p.admission = nil
    p.tool_turns = nil
    p.artifact = nil
    p.run_id, p.binding, p.scope, p.failed, p.occurrence = nil, nil, nil, nil, nil
    p.load_id = nil
  end

  local function handle_lead_program_loaded(body)
    local p = state.lead_program
    if p.load_id == nil or body.in_reply_to ~= p.load_id then return end
    p.load_id = nil
    local artifact = body.artifact
    local decoded, decode_error = mag_workspace.decode_artifact(artifact)
    if not decoded or decoded.kind ~= "program" then
      fail_open_requests({
        code = "lead_program_unavailable",
        message = tostring(decode_error or "Lead program has no executable data"),
      })
      emit("nefor-tui", chat_protocol.error_appended {
        title = "Lead program unavailable",
        message = tostring(decode_error or "mag.loaded did not carry a program envelope"),
        retryable = true,
      })
      return
    end
    p.artifact = artifact
    flush_pending_user_inputs()
  end

  handle_lead_program_error = function(body)
    local p = state.lead_program
    if p.load_id == nil or body.in_reply_to ~= p.load_id then return end
    p.load_id = nil
    emit("nefor-tui", chat_protocol.error_appended {
      title = "Lead program failed to compile",
      message = tostring(body.message),
      retryable = true,
    })
    fail_open_requests({ code = "lead_program_failed", message = tostring(body.message) })
    emit_idle_state("lead-program-load-failed")
  end

  -- Composition owns dynamic readiness; the snapshot resolver remains strict.
  local function provider_ready()
    local resolve = state.config.resolve_provider_readiness
    if resolve == nil then return true end
    local readiness = resolve(state.config.provider)
    assert(type(readiness) == "table", "provider readiness must be a tagged state")
    if readiness.status == "ready" then return true end
    if readiness.status == "failed" then
      local had_waiting_input = #state.pending_user_inputs > 0 or #state.deferred_queue > 0
      fail_open_requests({ code = "provider_unavailable", message = readiness.message })
      state.deferred_queue = {}
      if had_waiting_input then
        emit("nefor-tui", chat_protocol.error_appended { title = "Selected provider unavailable",
          message = readiness.message, retryable = false })
      end
      emit_idle_state("provider-unavailable")
      return false, "failed"
    end
    assert(readiness.status == "pending", "invalid provider readiness status")
    return false, "pending"
  end

  local function start_lead_program()
    local p = state.lead_program
    if p.run_id or p.failed then return end
    local snapshot, err = resolve_run_model_snapshot()
    if not snapshot then
      fail_open_requests({ code = "model_unavailable", message = err or "Lead model snapshot unavailable" })
      return
    end
    p.run_id = ids.mint_chat_run_id()
    p.binding = "lead-opening-" .. envelope.uuid_lite()
    p.occurrence = 0
    -- The lead program is a root; only a dispatched child has a parent_run_id.
    local ok, failure = envelope.checked_emit_as("agentic-loop", "mag", graph_protocol.execute {
      id = p.run_id, run_id = p.run_id, run_name = "lead",
      conversation_id = state.conversation_id, session_id = current_session_id(),
      principal = "lead", host_binding = p.binding, artifact = p.artifact, model_snapshot = snapshot,
    })
    if not ok then handle_execute_rejection({ in_reply_to = p.run_id, message = tostring(failure) }) end
  end

  local function optional_identifier(text)
    return { present = text ~= nil, value = text or "" }
  end

  local function prompt_messages(messages)
    local result = {}
    for i, message in ipairs(messages) do
      result[i] = { content = message.content, submission_ids = json.mark_array(message.submission_ids or {}),
        delivery_id = optional_identifier(message.delivery_id), input_cause = optional_identifier(message.input_cause),
        authored_prompt = optional_identifier(message.authored_prompt) }
    end
    return result
  end

  local handle_host_admission
  local function publish_command(id, constructor, value)
    local p = state.lead_program
    assert(not p.admission, "host command already awaiting admission")
    local occurrence = p.occurrence + 1
    if constructor == "Begin" then value.occurrence = occurrence end
    p.admission = { id = id, command = constructor, turn_id = value.turn_id }
    local admitted, err = envelope.checked_emit_as("agentic-loop", "mag", graph_protocol.host_input {
      id = id, run_id = p.run_id, session_id = current_session_id(), host_binding = p.binding,
      port = "person", packet = { occurrence = occurrence, value = { constructor = constructor, value = value } },
    })
    if not admitted then
      handle_host_admission({ in_reply_to = id, run_id = p.run_id, ok = false, error = tostring(err) })
    end
    return admitted
  end

  local function send_to_lead(id, constructor, value)
    if not state.lead_program.admission then return publish_command(id, constructor, value) end
    -- Begin waits in intake. A live turn can queue only one awaiting-ack
    -- Steer and one stopping Cancel; neither belongs to a successor turn.
    local turn = state.current_turn
    turn.commands = turn.commands or {}
    turn.commands[#turn.commands + 1] = { id, constructor, value }
    return true
  end

  local function submit_orchestrator_run(user_text, submission_ids, _input_cause, release_obligations, _delivery_id, intake, initial_messages)
    assert(state.current_run_id == nil, "lead intake dispatched while busy")
    local p = state.lead_program
    local run_model_snapshot, snapshot_error = resolve_run_model_snapshot()
    if not run_model_snapshot then
      emit("nefor-tui", chat_protocol.error_appended {
        title = "Lead model unavailable",
        message = snapshot_error,
        retryable = true,
      })
      fail_open_requests({ code = "model_unavailable", message = snapshot_error })
      for _, obligation in ipairs(release_obligations or {}) do
        request_lifecycle:release_all(obligation.request_ids, obligation.id)
      end
      emit_idle_state("lead-model-snapshot-unavailable")
      return nil
    end
    local run_id, turn_id = p.run_id, ids.mint_chat_run_id()
    state.current_run_id = run_id
    state.current_turn = {
      run_id    = run_id,
      turn_id   = turn_id,
      occurrence = p.occurrence + 1,
      started = true,
      user_text = user_text or "",
      manager_terminal = false,
      result_body = nil,
      request_ids = RequestLifecycle.copy_ids(submission_ids),
      intake = intake,
    }
    local turn_obligation = turn_obligation_id(state.current_turn)
    request_lifecycle:acquire_all(state.current_turn.request_ids, turn_obligation,
      current_session_id())
    for _, obligation in ipairs(release_obligations or {}) do
      request_lifecycle:release_all(obligation.request_ids, obligation.id)
    end
    emit_runtime_state("agentic_loop.run_start", { run_id = run_id })

    local snapshot = run_model_snapshot
    local admitted = send_to_lead(turn_id, "Begin", {
      turn_id = turn_id, messages = prompt_messages(initial_messages),
      selection = { provider = snapshot.provider, model = snapshot.model,
        reasoning_effort = optional_identifier(snapshot.reasoning_effort),
        provider_options = snapshot.provider_options or {} },
    })
    if not admitted then return nil end
    return run_id
  end

  -- Arrival is first acceptance in this serialized destination owner. The two
  -- payload stores share ONE selector; retries never receive a new ordinal.
  local function enqueue(queue, item)
    state.arrival_sequence = state.arrival_sequence + 1
    item.arrival = state.arrival_sequence
    item.delivery_id = "lead-delivery-" .. envelope.uuid_lite()
    queue[#queue + 1] = item
  end

  local function next_queue()
    local human, completion = state.pending_user_inputs[1], state.deferred_queue[1]
    if human == nil then return state.deferred_queue, "completion" end
    if completion == nil or human.arrival < completion.arrival then
      return state.pending_user_inputs, "human"
    end
    return state.deferred_queue, "completion"
  end

  local function take_prefix()
    local queue, kind = next_queue()
    if #queue == 0 then return nil end
    local other = kind == "human" and state.deferred_queue or state.pending_user_inputs
    local items, texts, request_ids, obligations = {}, {}, {}, {}
    while queue[1] and (not other[1] or queue[1].arrival < other[1].arrival) do
      local item = table.remove(queue, 1)
      items[#items + 1] = item
      texts[#texts + 1] = item.text
      for _, id in ipairs(item.submission_ids or item.request_ids or {}) do
        request_ids[#request_ids + 1] = id
        if kind == "human" then obligations[#obligations + 1] = { id = "input:" .. id, request_ids = { id } } end
      end
      if item.obligation_id then
        obligations[#obligations + 1] = { id = item.obligation_id, request_ids = item.request_ids }
      end
    end
    return { kind = kind, items = items, text = table.concat(texts, kind == "human" and "\n" or "\n\n---\n\n"),
      request_ids = RequestLifecycle.copy_ids(request_ids), obligations = obligations,
      delivery_id = items[1].delivery_id }
  end

  local function restore_prefix(pending)
    if pending.dropped then return end
    local queue = pending.kind == "human" and state.pending_user_inputs or state.deferred_queue
    for _, item in ipairs(pending.items) do
      local ids_for_item, retained = item.submission_ids or item.request_ids or {}, {}
      for _, id in ipairs(ids_for_item) do
        if request_lifecycle:is_forced(id) then
          request_lifecycle:release(id, item.obligation_id or ("input:" .. id))
        else retained[#retained + 1] = id end
      end
      if #ids_for_item == 0 or #retained > 0 then
        if item.submission_ids then item.submission_ids = retained else item.request_ids = retained end
        queue[#queue + 1] = item
      end
    end
    table.sort(queue, function(a, b) return a.arrival < b.arrival end)
  end

  local function flush_intake()
    if opening_blocks_work() or state.delivery_paused then return end
    if state.current_run_id ~= nil then
      local turn = state.current_turn
      if turn and turn.started and not turn.stopping and
          (turn.auto_steer or #state.deferred_queue > 0) then steer_pending_inputs() end
      return
    end
    if state.pending_steer or conversation_commit_pending() or not conversation_ready() then return end
    local p = state.lead_program
    if p.admission or p.artifact == nil or p.failed or not provider_ready() then return end
    if p.scope == nil then start_lead_program(); return end
    local groups, messages, request_ids, obligations = {}, {}, {}, {}
    local task, human_task
    while true do
      local group = take_prefix()
      if not group then break end
      groups[#groups + 1] = group
      task = task or group.text
      if group.kind == "human" then human_task = group.text end
      for _, id in ipairs(group.request_ids) do request_ids[#request_ids + 1] = id end
      for _, obligation in ipairs(group.obligations) do obligations[#obligations + 1] = obligation end
      messages[#messages + 1] = { role = "user", content = group.text,
        submission_ids = group.request_ids, delivery_id = group.delivery_id,
        input_cause = group.kind == "completion" and "internal_async_completion" or nil,
        authored_prompt = group.kind == "human" and group.text or nil }
    end
    if #groups == 0 then return end
    -- The task retains the authored human intent, when present. Context remains
    -- separate messages in arrival order; no completion masquerades as that task.
    local run = submit_orchestrator_run(human_task or task, RequestLifecycle.copy_ids(request_ids),
      not human_task and "internal_async_completion" or nil, obligations, nil, { groups = groups }, messages)
    if run and state.current_turn then
      for _, group in ipairs(groups) do
        if group.kind == "completion" then state.current_turn.auto_steer = true end
      end
    end
  end

  local function flush_deferred() flush_intake() end
  flush_pending_user_inputs = flush_intake

  local function kill_active_lead_run()
    local turn = state.current_turn
    if not turn or turn.stopping or turn.result_body then return false end
    turn.stopping = true
    return send_to_lead("lead-cancel-" .. envelope.uuid_lite(), "Cancel", { turn_id = turn.turn_id, reason = "interrupted by user" })
  end

  -- Graceful interrupt of the active lead run (NOT a kill). The kernel settles
  -- whatever capability the run is blocked on as a
  -- failed "interrupted by user" result and cancels the real work (a bash
  -- subprocess dies, a provider round aborts); the lead re-fires with that
  -- failure in context and winds the turn down with a real final answer. The run
  -- SURVIVES — `current_run_id` stays set — so the turn closes through the normal
  -- `mag.run_result status:"completed"` path. The manager's terminal projection
  -- is the commit boundary, so there is no completed-but-unrecorded promotion.
  local function interrupt_active_lead_run()
    if state.current_run_id == nil then
      -- The lead is idle: it dispatched fire-and-forget sub-runs (the `mag`
      -- execute tool acks "executing" and the turn completes) and is no longer
      -- blocked on anything this entry point can see. Those detached runs are
      -- interrupted by lead-workflow's own `chat.interrupt_all` subscription
      -- (it owns state.active_runs). Log so the next live repro is diagnosable
      -- without a full trace — an interrupt landing here is expected whenever the
      -- churning work is detached rather than a direct lead tool call.
      nefor.log.warn(
        "agentic-loop: interrupt with no active lead run — lead is idle; " ..
        "detached dispatched runs are interrupted by lead-workflow", {})
      return false
    end
    emit("mag", graph_protocol.interrupt_run { run_id = state.current_run_id })
    nefor.log.info("agentic-loop: graceful interrupt requested for active lead run", {
      run_id = state.current_run_id,
    })
    return true
  end

  local function discard_pending_inputs(reason)
    reason = reason or { code = "interrupted", message = "Queued request was cancelled" }
    local inputs = state.pending_user_inputs
    state.pending_user_inputs = {}
    for _, group in ipairs(state.pending_steer and state.pending_steer.groups or {}) do
      if group.kind == "human" then
        group.dropped = true
        for _, input in ipairs(group.items) do inputs[#inputs + 1] = input end
      end
    end
    for _, input in ipairs(inputs) do
      for _, request_id in ipairs(input.submission_ids or {}) do
        request_lifecycle:force(request_id, "interrupted", reason)
        request_lifecycle:release(request_id, "input:" .. request_id)
      end
    end
  end

  local function interrupt_opening_inputs()
    pending_opening, startup_opening = nil, nil
    state.resume_id = nil
    state.pending_context_request = nil
    discard_pending_inputs({ code = "interrupted", message = "Session reconstruction did not complete" })
    -- An explicit interrupt may already have released a queued input's
    -- obligation while reconstruction still blocked its terminal event.
    request_lifecycle:recheck_all()
  end

  local function cancel(drop_queued, turn_id)
    if turn_id ~= nil and (not state.current_turn or state.current_turn.turn_id ~= turn_id
        or state.current_turn.manager_terminal) then return end
    state.delivery_paused = true
    if drop_queued or state.current_run_id == nil then discard_pending_inputs() end
    kill_active_lead_run()
  end

  steer_pending_inputs = function()
    local turn = state.current_turn
    if turn == nil or turn.stopping or turn.steer_rejected
        or (state.pending_steer and state.pending_steer.awaiting_ack) then return false end
    local groups, messages = {}, {}
    while true do
      local group = take_prefix()
      if not group then break end
      groups[#groups + 1] = group
      if group.kind == "completion" then turn.auto_steer = true end
      messages[#messages + 1] = { role = "user", content = group.text,
        submission_ids = group.request_ids, delivery_id = group.delivery_id,
        input_cause = group.kind == "completion" and "internal_async_completion" or nil,
        authored_prompt = group.kind == "human" and group.text or nil }
    end
    if #groups == 0 then return false end
    local pending = state.pending_steer or { run_id = turn.run_id, groups = {} }
    pending.id = "lead-steer-" .. envelope.uuid_lite()
    pending.awaiting_ack = true
    for _, group in ipairs(groups) do
      group.batch_id = pending.id
      pending.groups[#pending.groups + 1] = group
    end
    state.pending_steer = pending
    send_to_lead(pending.id, "Steer", { turn_id = turn.turn_id, messages = prompt_messages(messages) })
    return true
  end

  -- MAG's steer ack means volatile acceptance, NOT canonical insertion. Retain
  -- every obligation until the manager projects that exact completed message.
  local function handle_run_steered(body)
    local pending = state.pending_steer
    if pending == nil or body.in_reply_to ~= pending.id then return end
    pending.awaiting_ack = false
    if body.accepted == true and body.run_id == pending.run_id then
      if #pending.groups == 0 then state.pending_steer = nil end
      flush_intake()
      return
    end
    local retained = {}
    for _, group in ipairs(pending.groups) do
      if group.batch_id == pending.id then restore_prefix(group) else retained[#retained + 1] = group end
    end
    pending.groups = retained
    if #retained == 0 then state.pending_steer = nil end
    if state.current_turn then state.current_turn.steer_rejected = true end
    -- Do not retry against the same ended/not-yet-live actor. run_started or
    -- terminal commitment will retry the preserved prefix.
  end

  settle_pending_steer = function(turn)
    local pending = state.pending_steer
    if not pending or pending.run_id ~= turn.run_id then return end
    state.pending_steer = nil
    for _, group in ipairs(pending.groups) do restore_prefix(group) end
  end

  local function commit_initial_message(turn, message)
    local groups = turn.intake and turn.intake.groups
    if not groups or not groups[1] or groups[1].delivery_id ~= message.delivery_id then return end
    local group = table.remove(groups, 1)
    if group.kind == "human" then
      emit("nefor-tui", chat_protocol.queue_steered { submission_ids = group.request_ids, text = group.text })
    end
    if #groups == 0 then turn.intake = nil end
  end

  local function commit_steered_message(change)
    local pending, turn = state.pending_steer, state.current_turn
    local message = change.message
    if not pending or not turn or type(message) ~= "table" or message.turn_id ~= turn.turn_id then return end
    local group = pending.groups[1]
    if not group or message.delivery_id ~= group.delivery_id then return end
    table.remove(pending.groups, 1)
    if not group.dropped then
      request_lifecycle:acquire_all(group.request_ids, turn_obligation_id(turn))
      for _, id in ipairs(group.request_ids) do turn.request_ids[#turn.request_ids + 1] = id end
      turn.request_ids = RequestLifecycle.copy_ids(turn.request_ids)
      for _, obligation in ipairs(group.obligations) do
        request_lifecycle:release_all(obligation.request_ids, obligation.id)
      end
      if group.kind == "human" then
        emit("nefor-tui", chat_protocol.queue_steered { submission_ids = group.request_ids, text = group.text })
      end
    end
    if #pending.groups == 0 and not pending.awaiting_ack then state.pending_steer = nil end
    flush_intake()
  end

  -- Session interrupt-all: gracefully interrupt the current turn and drop
  -- everything queued behind it. Unlike the old kill path, the run is NOT killed
  -- — it winds down to a final answer, so we keep `current_run_id` and do NOT
  -- force idle (the run is still working; it settles through the normal
  -- completed path). The deferred relay queue is kept (matching the prior
  -- behaviour): a dispatched run's completion still reaches the model on the next
  -- submit.
  local function cancel_all()
    state.delivery_paused = true
    if state.current_turn then state.current_turn.stopping = true end
    local interrupted = interrupt_active_lead_run()
    local dropped_inputs = #state.pending_user_inputs
    discard_pending_inputs()
    nefor.log.info("agentic-loop: cancel_all (graceful interrupt)", {
      interrupted_lead_run = interrupted,
      deferred_queued = #state.deferred_queue,
      dropped_pending_inputs = dropped_inputs,
    })
    return {
      chat = interrupted,
      deferred = #state.deferred_queue,
      pending_inputs = dropped_inputs,
    }
  end

  local function compaction_failure(message, pending)
    pending = pending or {}
    emit("nefor-tui", chat_protocol.compaction_failed {
      provider = pending.provider or state.config.provider,
      model = pending.model or state.config.model,
      trigger = pending.trigger or "manual",
      message = message,
    })
  end

  local function handle_chat_compaction_request(body)
    if state.pending_compaction ~= nil or state.pending_context_request ~= nil then
      compaction_failure("conversation context operation is already in progress")
      return
    end
    if state.current_run_id ~= nil then
      compaction_failure("cannot compact context while a lead turn is running")
      return
    end
    if state.conversation:history_length() == 0 then
      compaction_failure("nothing to compact")
      return
    end

    if not conversation_ready() then
      compaction_failure("conversation context is not ready")
      return
    end
    local request_id = "conversation-compaction-" .. envelope.uuid_lite()
    local pending = { request_id = request_id, trigger = body.trigger or "manual" }
    local run_model_snapshot, snapshot_error = resolve_run_model_snapshot()
    if snapshot_error ~= nil then
      compaction_failure(snapshot_error, pending)
      return
    end
    state.pending_compaction = pending
    local request = conversation_protocol.context_compact_request {
      request_id = request_id,
      conversation_id = state.conversation_id,
      provider = state.config.provider,
      model = state.config.model,
    }
    if run_model_snapshot ~= nil then
      request.provider = run_model_snapshot.provider
      request.model = run_model_snapshot.model
      request.provider_options = run_model_snapshot.provider_options
    end
    pending.request = request
    request_context("manual-compaction")
  end

  local function submit_manual_compaction(context)
    local pending = state.pending_compaction
    if not pending or not pending.request then return end
    local request = pending.request
    local cutoff = context.safe_history_cutoff
    if context.pending_compaction or type(cutoff) ~= "number" or cutoff == 0 or type(context.policy_state) ~= "table"
        or context.policy_state.epoch_id == nil or context.watermark == nil or context.history_id == nil then
      state.pending_compaction = nil
      compaction_failure("canonical context is unavailable or has no safe compaction prefix", pending)
      return
    end
    request.epoch_id = context.policy_state.epoch_id
    request.history_id = context.history_id
    request.context_watermark = context.watermark
    request.history_cutoff = cutoff
    request.trigger = "manual"
    pending.request = nil
    emit("conversation-manager", request)
  end

  -- Mid-chat /model picker. A switch refreshes the manager-owned universal
  -- context before another turn may start; the provider edge decides whether
  -- its opaque checkpoint is compatible or full history is required.
  local function set_model(provider, model)
    if type(provider) == "string" and #provider > 0 then
      -- Reasoning effort is provider-specific vocabulary. Carrying the previous
      -- provider's effort across a cross-provider switch would send a value the
      -- new provider never advertised; the new provider's default applies until
      -- the user selects one again.
      if state.config.provider ~= provider then
        state.config.reasoning_effort = nil
      end
      state.config.provider = provider
    end
    if type(model) == "string" and #model > 0 then
      state.config.model = model
    end
    record_configuration()
  end

  local function set_reasoning_effort(provider, effort)
    -- An effort command is scoped to the acknowledged provider. A stale UI
    -- command must not switch providers or pair its effort with a different model.
    if provider ~= nil and provider ~= state.config.provider then return end
    if type(effort) ~= "string" or #effort == 0 then return end
    state.config.reasoning_effort = effort
    record_configuration()
    emit(nil, session_protocol.reasoning_selection_ack {
      provider = state.config.provider,
      effort   = effort,
    })
  end

  local function set_mode(mode)
    if mode == "normal" then mode = "safe" end
    if mode ~= "safe" and mode ~= "auto" and mode ~= "yolo" then return end
    emit(state.config.tool_gate, tool_protocol.set_mode {
      mode = mode,
    })
    nefor.log.info("agentic-loop.set_mode: tool-gate mode requested", { mode = mode })
  end

  local lead_ended_message = "Lead host has ended; open a new session"
  local function handle_chat_input_submit(body)
    local text = body.text or ""
    if type(text) ~= "string" or #text == 0 then return end
    local request_id = type(body.submission_id) == "string" and body.submission_id
      or "submission-" .. envelope.uuid_lite()
    local submission_ids = { request_id }
    if request_lifecycle:get(request_id) ~= nil then return end
    request_lifecycle:accept(request_id, current_session_id())
    request_lifecycle:acquire(request_id, "input:" .. request_id, current_session_id())

    if state.lead_program.failed then
      request_lifecycle:set_terminal(submission_ids, "error", "", { code = "lead_run_ended", message = lead_ended_message })
      request_lifecycle:release_all(submission_ids, "input:" .. request_id)
      return
    end
    state.delivery_paused = false
    enqueue(state.pending_user_inputs, { text = text, submission_ids = submission_ids })
    if state.opening_failed then discard_pending_inputs(); return end
    if opening_blocks_work() then return end

    nefor.log.info("agentic-loop: chat.input.submit received", {
      text_len = #text,
      text_preview = string.sub(text, 1, 80),
      busy = state.current_run_id ~= nil,
      deferred_queued = #state.deferred_queue,
      user_queued = #state.pending_user_inputs - 1,
    })

    ensure_conversation_id()
    ensure_lead_program_loaded()
    if not provider_ready() then return end
    flush_intake()
  end

  local function handle_chat_model_set(body)
    local model = body.model
    local provider = body.provider
    if type(provider) ~= "string" or provider == ""
        or type(model) ~= "string" or model == "" then return end
    nefor.log.info("agentic-loop: chat.model.set received", {
      provider = provider, model = model, previous = state.config.model,
    })
    state.pending_model_selection = { provider = provider, model = model }
  end

  local function handle_chat_model_set_ack(body)
    local pending = state.pending_model_selection
    if type(pending) ~= "table" or body.provider ~= pending.provider
        or body.model ~= pending.model then return end
    local provider_changed = state.config.provider ~= pending.provider
    state.config.provider = pending.provider
    state.config.model = pending.model
    if type(body.reasoning_effort) == "string" and body.reasoning_effort ~= "" then
      state.config.reasoning_effort = body.reasoning_effort
    elseif provider_changed then
      state.config.reasoning_effort = nil
    end
    state.pending_model_selection = nil
    record_configuration()
    request_context("model-changed")
  end

  local function handle_chat_model_set_failed(body)
    local pending = state.pending_model_selection
    if type(pending) ~= "table" or body.provider ~= pending.provider
        or body.model ~= pending.model then return end
    state.pending_model_selection = nil
  end

  local function handle_chat_reasoning_set(body)
    local effort = body.effort or body.reasoning_effort
    local provider = body.provider
    if type(effort) == "string" and #effort > 0 then
      nefor.log.info("agentic-loop: chat.reasoning.set received", {
        provider = provider, effort = effort, previous = state.config.reasoning_effort,
      })
      set_reasoning_effort(provider, effort)
    end
  end

  -- ── turn lifecycle (kernel events) ────────────────────────────────────

  local function handle_mag_run_started(body)
    local p = state.lead_program
    if not p.run_id or body.run_id ~= p.run_id or p.failed or p.scope then return end
    p.scope = body.scope
    flush_intake()
  end

  local function nested_message(value)
    local current = value
    for _ = 1, 8 do
      if type(current) ~= "table" then return nil end
      if type(current.message) == "string" and #current.message > 0 then
        return current.message
      end
      current = current.value
    end
    return nil
  end

  local function last_output_text(value)
    if type(value) ~= "table" then return nil end
    local last = value.last_output
    if type(last) == "string" and #last > 0 then return last end
    if type(last) ~= "table" then return nil end
    if type(last.text) == "string" and #last.text > 0 then return last.text end
    if type(last.text_answer) == "string" and #last.text_answer > 0 then
      return last.text_answer
    end
    return nil
  end

  local function error_display(raw, partial)
    raw = type(raw) == "string" and raw
        or "The agent run failed before producing a usable answer."
    local lower = raw:lower()
    if lower:find("overload", 1, true)
        or lower:find("temporarily unavailable", 1, true) then
      return {
        title = "Provider temporarily unavailable",
        message = "The model provider is overloaded right now. Please try again.",
        retryable = true,
        partial = partial,
      }
    end
    if lower:find("auth not connected", 1, true)
        or lower:find("login required", 1, true) then
      return {
        title = "Login required",
        message = state.config.login_message,
        retryable = false,
        partial = partial,
      }
    end
    if lower:find("semantic_type", 1, true)
        or lower:find("constructor_id", 1, true)
        or lower:find("arrival_id", 1, true) then
      raw = "The agent run failed before producing a usable answer."
    end
    return {
      title = "Agent run failed",
      message = raw,
      retryable = false,
      partial = partial,
    }
  end

  local function decode_terminal_result(result)
    if type(result) ~= "table" then return { kind = "malformed" } end
    if result.constructor == "Ok" and type(result.value) == "string" then
      return { kind = "value", value = result.value }
    elseif result.constructor == "Error" and type(result.value) == "table" then
      return { kind = "error", display = error_display(nested_message(result.value.reason), last_output_text(result.value)) }
    end
    return { kind = "malformed" }
  end

  -- Terminal close of the lead's lead program.
  --   completed — the answer already painted into the transcript via the
  --     prefix-bound stream (exactly how the lead's final answer renders
  --     today); when no stream flowed (a non-streaming provider), the text
  --     is appended so the turn is never silently empty. Canonical history
  --     waits for conversation-manager's correlated terminal turn projection,
  --     so the next queued turn can only start from committed context.
  --   failed/killed — surfaced locally after the manager has committed the
  --     corresponding failed/interrupted terminal projection.
  local function finish_mag_run_result(body)
    local turn = state.current_turn
    if turn == nil or body.run_id ~= turn.run_id then return end
    local run_id = turn.run_id
    settle_pending_steer(turn)
    for _, group in ipairs(turn.intake and turn.intake.groups or {}) do
      if group.kind == "completion" then
        -- The manager fence proves no canonical insertion. Preserve original
        -- obligations, and require a fresh submit rather than retrying a failure.
        if #state.pending_user_inputs == 0 then state.delivery_paused = true end
        for _, obligation in ipairs(group.obligations) do
          request_lifecycle:acquire_all(obligation.request_ids, obligation.id)
        end
        restore_prefix(group)
      end
    end
    local request_ids = turn.request_ids or {}
    local turn_obligation = turn_obligation_id(turn)
    state.current_run_id = nil
    state.current_turn = nil

    if body.status == "completed" then
      local decoded = decode_terminal_result(body.result)
      if decoded.kind == "error" or decoded.kind == "malformed" then
        local display = decoded.display or {
          title = "Invalid agent result",
          message = "The agent run returned malformed typed terminal data.",
          retryable = false,
        }
        emit("nefor-tui", chat_protocol.error_appended {
          title = display.title,
          message = display.message,
          retryable = display.retryable,
        })
        nefor.log.warn("agentic-loop: lead turn returned a business error", {
          run_id = run_id,
          error = display.message,
          history_len = state.conversation:history_length(),
        })
        request_lifecycle:set_terminal(request_ids, "error", "", {
          code = decoded.kind == "malformed" and "invalid_terminal_result" or "agent_error",
          message = display.message,
        })
        request_lifecycle:release_all(request_ids, turn_obligation)
        flush_deferred()
        flush_pending_user_inputs()
        emit_idle_if_idle(run_id)
        return
      end
      local answer = decoded.value
      nefor.log.info("agentic-loop: lead turn completed", {
        run_id = run_id,
        answer_len = #answer, history_len = state.conversation:history_length(),
      })
      request_lifecycle:set_terminal(request_ids, "success", answer)
      request_lifecycle:release_all(request_ids, turn_obligation)
      flush_deferred()
      flush_pending_user_inputs()
      emit_idle_if_idle(run_id)
      return
    end

    if body.status == "killed" then
      -- The conversation manager's interrupted projection owns durable context.
      nefor.log.info("agentic-loop: lead turn killed", {
        run_id = run_id, history_len = state.conversation:history_length(),
      })
      request_lifecycle:set_terminal(request_ids, "interrupted", "", {
        code = "interrupted",
        message = "request interrupted",
      })
      request_lifecycle:release_all(request_ids, turn_obligation)
      if #state.pending_user_inputs > 0 then
        flush_pending_user_inputs()
      else
        emit_idle_state("cancelled", run_id)
      end
      return
    end

    -- failed (and anything else terminal we don't recognize).
    local failure = turn.context_failure or {
      code = tostring(body.status or "failed"),
      message = tostring(body.error or "agent run failed"),
    }
    local display = error_display(failure.message)
    emit("nefor-tui", chat_protocol.error_appended {
      title = display.title,
      message = display.message,
      retryable = display.retryable,
    })
    -- Durable failed-turn context was committed by conversation-manager before
    -- this local settlement path became eligible.
    nefor.log.warn("agentic-loop: lead turn failed", {
      run_id = run_id, error = failure.message, status = body.status,
      history_len = state.conversation:history_length(),
    })
    request_lifecycle:set_terminal(request_ids, "error", "", failure)
    request_lifecycle:release_all(request_ids, turn_obligation)
    flush_deferred()
    flush_pending_user_inputs()
    emit_idle_if_idle(run_id)
  end

  -- A rejected execute has no kernel run or manager projection to wait for.
  -- Keep it separate from accepted-run results and ignore stale/duplicate errors.
  handle_execute_rejection = function(body)
    local turn = state.current_turn
    local p = state.lead_program
    if p.run_id and not p.scope and not p.failed and body.in_reply_to == p.run_id then
      p.failed = true
      fail_open_requests({ code = "lead_execute_rejected", message = tostring(body.message) })
      emit_idle_state("lead-execute-rejected")
      return true
    end
    if turn == nil or turn.result_body ~= nil or body.in_reply_to ~= turn.turn_id then return false end
    local run_id, request_ids = turn.run_id, turn.request_ids or {}
    for _, group in ipairs(turn.intake and turn.intake.groups or {}) do
      if group.kind == "completion" then
        if #state.pending_user_inputs == 0 then state.delivery_paused = true end
        for _, obligation in ipairs(group.obligations) do request_lifecycle:acquire_all(obligation.request_ids, obligation.id) end
        restore_prefix(group)
      end
    end
    state.current_run_id = nil
    state.current_turn = nil
    settle_pending_steer(turn)
    local message = tostring(body.message or "Lead execution was rejected before starting")
    emit("nefor-tui", chat_protocol.error_appended { title = "Lead execution rejected",
      message = message, retryable = true })
    request_lifecycle:set_terminal(request_ids, "error", "", {
      code = "execute_rejected", message = message,
    })
    request_lifecycle:release_all(request_ids, turn_obligation_id(turn))
    flush_deferred()
    flush_pending_user_inputs()
    emit_idle_if_idle(run_id)
    return true
  end

  local function finish_fenced_turn(turn)
    finish_mag_run_result(turn.result_body)
    -- Reconciliation may have restored undelivered work. A dead host can
    -- neither accept that work nor promote the queue to another Begin.
    if turn.host_loss then fail_open_requests(turn.host_loss) end
  end

  local function join_turn_result(body)
    local turn = state.current_turn
    if turn == nil or body.run_id ~= turn.run_id then return end
    turn.result_body = deep_clone(body)
    turn.stopping = true
    if turn.manager_terminal then finish_fenced_turn(turn); return end
    -- All MAG writes (including teardown) precede its terminal envelope. A query
    -- on the same manager mailbox therefore fences both the no-activation case
    -- and delayed projections without guessing from kernel status.
    if turn.terminal_query == nil then
      turn.terminal_query = "lead-terminal-" .. envelope.uuid_lite()
      emit("conversation-manager", conversation_protocol.context_request {
        request_id = turn.terminal_query, conversation_id = state.conversation_id, turn_id = turn.turn_id, view = "deliveries" })
    end
  end

  local function handle_mag_run_result(body)
    local p = state.lead_program
    if not p.run_id or body.run_id ~= p.run_id or p.failed then return end
    p.failed, p.scope, p.admission = true, nil, nil
    local loss = { code = "lead_run_ended", message = tostring(body.error or body.status) }
    local turn = state.current_turn
    if not turn then fail_open_requests(loss); return end
    turn.host_loss = loss
    if not turn.result_body then
      join_turn_result({ run_id = p.run_id, status = "failed", error = loss.message })
    end
  end

  local function handle_host_outcome(body)
    local p, turn = state.lead_program, state.current_turn
    if not turn or turn.result_body or body.run_id ~= p.run_id or body.host_binding ~= p.binding
        or body.session_id ~= current_session_id() or body.port ~= "turns" or type(body.packet) ~= "table" or type(body.packet.value) ~= "table"
        or body.packet.occurrence ~= turn.occurrence then return end
    local report = body.packet.value
    if report.constructor == "Settled" then
      join_turn_result({ run_id = p.run_id, status = "completed", result = report.value })
    elseif report.constructor == "Cancelled" then
      join_turn_result({ run_id = p.run_id, status = "killed" })
    end
  end

  -- Publication reserves the next occurrence. Only MAG acceptance consumes it,
  -- even when the generating turn has already settled canonically.
  handle_host_admission = function(body)
    local p, turn = state.lead_program, state.current_turn
    local receipt = p.admission
    if not receipt or body.in_reply_to ~= receipt.id or body.run_id ~= p.run_id
        or (body.host_binding ~= nil and body.host_binding ~= p.binding) or type(body.ok) ~= "boolean" then return false end
    p.admission = nil
    if body.ok then p.occurrence = p.occurrence + 1 end
    if not turn or turn.turn_id ~= receipt.turn_id then
      flush_intake()
      return true
    end
    if receipt.command == "Steer" then
      handle_run_steered({ in_reply_to = body.in_reply_to, run_id = body.run_id, accepted = body.ok })
    elseif not body.ok and receipt.command == "Begin" then
      handle_execute_rejection({ in_reply_to = body.in_reply_to, message = body.error })
    elseif not body.ok and not turn.result_body and not turn.manager_terminal then
      turn.stopping = false
      emit("nefor-tui", chat_protocol.error_appended { title = "Stop rejected", message = tostring(body.error), retryable = true })
    end
    if state.current_turn == turn and not turn.result_body and not turn.manager_terminal
        and turn.commands and #turn.commands > 0 then
      publish_command(table.unpack(table.remove(turn.commands, 1)))
    end
    return true
  end

  local function settle_unknown_requests(err)
    state.current_run_id = nil
    state.current_turn = nil
    state.pending_user_inputs = {}
    state.deferred_queue = {}
    state.pending_steer = nil
    return request_lifecycle:authority_lost(err)
  end

  local function handle_terminal_snapshot(body)
    local turn = state.current_turn
    if not turn or body.request_id ~= turn.terminal_query or body.conversation_id ~= state.conversation_id then return end
    turn.terminal_query = nil
    if body.found ~= true or type(body.context) ~= "table" then
      settle_unknown_requests({ code = "terminal_context_unavailable", message = "Canonical terminal context unavailable" })
      return
    end
    -- Projections normally precede the snapshot. Reconcile by immutable identity
    -- as well, so a duplicate/delayed projection cannot restore committed work.
    for _, message in ipairs(body.context.messages or {}) do
      if message.turn_id == turn.turn_id and message.status == "completed" then
        commit_initial_message(turn, message)
        commit_steered_message({ message = message })
      end
    end
    finish_fenced_turn(turn)
  end

  local terminal_turn_changes = {
    turn_completed = true,
    turn_failed = true,
    turn_interrupted = true,
  }

  local function handle_conversation_projection_delta(body)
    -- Replay folds recorded facts without running live delta side effects.
    if body.replay == true or historical then return end
    local change = body.change
    if type(change) ~= "table" then return end
    if change.kind == "conversation_created" then
      if state.pending_conversation_create == nil or body.conversation_id ~= state.conversation_id then return end
    end
    local applied, decoded = state.conversation:apply_delta(body)
    if not applied then return end
    change = decoded or change

    if change.kind == "rewind_committed" then
      -- The chat replaces the old draft and its optimistic human queue. Relay
      -- completions are separate obligations and remain queued for later.
      state.delivery_paused = true
      discard_pending_inputs({ code = "conversation_rewound", message = "Queued request was dropped by rewind" })
      return
    end

    if change.kind == "content_chunk_appended" then
      local turn = state.current_turn
      local chunk = change.chunk
      if turn ~= nil and change.turn_id == turn.turn_id and type(chunk) == "table"
          and type(chunk.data) == "string" and chunk.data ~= "" then
        if chunk.kind == "text" then
          fire_observers(state.stream_observers, chunk.data)
        elseif chunk.kind == "reasoning" then
          fire_observers(state.reasoning_observers, chunk.data)
        end
      end
    end

    if change.kind == "conversation_created" then
      state.conversation_id = body.conversation_id
      state.pending_conversation_create = nil
      emit("conversation-manager", conversation_protocol.active_set {
        request_id = "conversation-active-" .. envelope.uuid_lite(),
        conversation_id = body.conversation_id,
      })
      if not record_system_prompt(body.conversation_id) then
        flush_pending_user_inputs()
        flush_deferred()
        emit_ready_if_ready()
      end
      return
    end

    local pending_system = state.pending_system_seed
    local completed_message_id = change.message_id
    if completed_message_id == nil and type(change.message) == "table" then
      completed_message_id = change.message.id
    end
    if change.kind == "message_completed" and type(pending_system) == "table"
        and completed_message_id == pending_system.message_id then
      state.pending_system_seed = nil
      flush_pending_user_inputs()
      flush_deferred()
      request_lifecycle:recheck_all()
      emit_ready_if_ready()
      return
    end

    if change.kind == "message_completed" then
      local turn = state.current_turn
      if turn and turn.intake and type(change.message) == "table" then
        commit_initial_message(turn, change.message)
      end
      commit_steered_message(change)
    end

    if terminal_turn_changes[change.kind] then
      local turn = state.current_turn
      if turn ~= nil and change.run_id == turn.run_id
          and change.turn_id == turn.turn_id then
        local detail = change.terminal and change.terminal.error
        if change.kind == "turn_failed" and type(detail) == "table"
            and detail.code == "conversation_context_too_large" then
          turn.context_failure = error_value.normalize(detail)
        end
        turn.manager_terminal = true
        if turn.result_body ~= nil then finish_fenced_turn(turn) end
      end
      return
    end

    local pending = state.pending_compaction
    local change_request_id = change.request_id
        or (type(change.compaction) == "table" and change.compaction.request_id)
    if type(pending) == "table" and change_request_id == pending.request_id then
      if change.kind == "context_compaction_completed" then
        state.pending_compaction = nil
        emit("nefor-tui", chat_protocol.compaction_commit {
          request_id = change_request_id,
          provider = state.config.provider,
          model = state.config.model,
          display_summary = "Context compacted.",
        })
        request_context("compaction-completed")
      elseif change.kind == "context_compaction_failed" then
        state.pending_compaction = nil
        local detail = type(change.compaction) == "table" and change.compaction.error
          or change.error
        compaction_failure(error_value.display(detail, "context_compaction_failed",
          "context compaction failed"), pending)
        flush_pending_user_inputs()
        flush_deferred()
      end
    end
  end

  local function restore_generation(provenance)
    if type(provenance) ~= "table" or type(provenance.provider) ~= "string" or provenance.provider == ""
        or type(provenance.model) ~= "string" or provenance.model == "" then return end
    local changed = false
    for _, key in ipairs({ "provider", "model", "reasoning_effort" }) do
      local value = provenance[key]
      if type(value) == "string" and value ~= "" and state.config[key] ~= value then
        state.config[key] = value
        changed = true
      end
    end
    if changed then
      nefor.log.info("agentic-loop: /resume restored canonical conversation configuration", {
        provider = state.config.provider,
        model = state.config.model,
        reasoning_effort = state.config.reasoning_effort,
      })
    end
    if type(state.config.model) == "string" and state.config.model ~= "" then
      emit(nil, session_protocol.model_selection_ack {
        provider = state.config.provider,
        model = state.config.model,
        reasoning_effort = state.config.reasoning_effort,
        selection_origin = "session_history",
        session_id = current_session_id(),
      })
    end
    if type(state.config.reasoning_effort) == "string"
        and state.config.reasoning_effort ~= "" then
      emit(nil, session_protocol.reasoning_selection_ack {
        provider = state.config.provider,
        effort = state.config.reasoning_effort,
      })
    end
  end

  local function handle_conversation_context_snapshot(body)
    local pending = state.pending_context_request
    if type(pending) ~= "table" or body.request_id ~= pending.id then return end
    state.pending_context_request = nil
    local resume = pending.reason == "resume"
    local empty_resume = resume and body.found == false and body.conversation_id == nil
    local manual = pending.reason == "manual-compaction"
    -- The manual query fences the cutoff; it does not replace local history.
    local found = manual and body.found == true and body.conversation_id == state.conversation_id
      and type(body.context) == "table"
    if not manual and not empty_resume then found = state.conversation:apply_snapshot(body, resume) end
    if not empty_resume and not found then
      if pending.reason == "manual-compaction" then
        local compaction = state.pending_compaction
        state.pending_compaction = nil
        compaction_failure("conversation context unavailable", compaction)
      end
      state.context_error = "conversation context unavailable"
      if resume then
        state.opening_failed = true
        interrupt_opening_inputs()
      else
        fail_open_requests({ code = "context_unavailable", message = state.context_error })
      end
      emit("nefor-tui", chat_protocol.error_appended {
        title = "Conversation context unavailable",
        message = "Conversation manager returned no matching context.",
        retryable = true,
      })
      return
    end
    state.context_error = nil
    if resume then
      state.conversation_id = state.conversation:id()
      restore_generation(body.last_generation)
      if empty_resume then ensure_conversation_id() end
      ensure_lead_program_loaded()
    end
    if pending.reason == "manual-compaction" then submit_manual_compaction(body.context) end
    flush_pending_user_inputs()
    flush_deferred()
    request_lifecycle:recheck_all()
    emit_ready_if_ready()
    emit_idle_if_idle()
  end

  local function handle_conversation_rejection(body)
    if body.event_id == state.pending_conversation_create then
      state.pending_conversation_create = nil
      state.conversation_id = nil
      fail_open_requests({ code = "conversation_rejected", message = tostring(body.code) })
      emit("nefor-tui", chat_protocol.error_appended {
        title = "Conversation unavailable",
        message = tostring(body.code or "conversation manager rejected creation"),
        retryable = true,
      })
      return
    end
    local pending_system = state.pending_system_seed
    if type(pending_system) == "table"
        and body.event_id == pending_system.completed_event_id then
      state.pending_system_seed = nil
      fail_open_requests({ code = "conversation_rejected", message = tostring(body.code) })
      emit("nefor-tui", chat_protocol.error_appended {
        title = "Conversation unavailable",
        message = tostring(body.code or "conversation manager rejected the system prompt"),
        retryable = true,
      })
      return
    end
    local pending = state.pending_compaction
    if type(pending) == "table"
        and body.event_id == "compaction:" .. pending.request_id .. ":requested" then
      state.pending_compaction = nil
      compaction_failure(error_value.display(body, "context_compaction_rejected",
        "context compaction rejected"), pending)
      flush_pending_user_inputs()
      flush_deferred()
    end
  end

  local function handle_conversation_query_rejection(body)
    local turn = state.current_turn
    if turn and body.request_id == turn.terminal_query then
      if body.conversation_id and body.conversation_id ~= state.conversation_id then return end
      if body.code == "conversation_context_too_large" then
        emit("nefor-tui", chat_protocol.error_appended { title = "Conversation context unavailable",
          message = body.message, retryable = false })
        settle_unknown_requests({ code = body.code, message = body.message })
        emit_idle_if_idle(turn.run_id)
      else
        settle_unknown_requests({ code = "terminal_context_unavailable", message = tostring(body.code) })
      end
      return
    end
    local pending = state.pending_context_request
    if type(pending) ~= "table" or body.request_id ~= pending.id then return end
    if pending.reason ~= "resume" and body.conversation_id and body.conversation_id ~= state.conversation_id then return end
    local message = body.message or tostring(body.code or "conversation context query rejected")
    state.pending_context_request = nil
    if pending.reason == "manual-compaction" then
      local compaction = state.pending_compaction
      state.pending_compaction = nil
      compaction_failure(message, compaction)
    end
    state.context_error = message
    if pending.reason == "resume" then
      state.opening_failed = true
      interrupt_opening_inputs()
    else
      fail_open_requests({ code = body.code == "conversation_context_too_large" and body.code or "context_unavailable",
        message = message })
    end
    emit("nefor-tui", chat_protocol.error_appended {
      title = "Conversation context unavailable",
      message = state.context_error,
      retryable = true,
    })
    flush_pending_user_inputs()
    flush_deferred()
  end

  -- The gate replies with the outer capability id only. Keep its generating
  -- turn until that one reply, even if a later Begin has already arrived.
  local function handle_gate_invoke(body)
    local inv, p = body.invocation, state.lead_program
    if p.failed or not p.run_id or type(inv) ~= "table" or inv.run_id ~= p.run_id
        or type(inv.turn_id) ~= "string" or type(body.id) ~= "string" or inv.capability_id ~= body.id then return end
    p.tool_turns = p.tool_turns or {}
    if p.tool_turns[body.id] then return end
    p.tool_turns[body.id] = inv.turn_id
    fire_observers(state.tool_start_observers, body.id, body.name, body.args, inv.turn_id)
  end

  local function handle_gate_result(body)
    local calls = state.lead_program.tool_turns
    local turn_id = calls and calls[body.id]
    if not turn_id then return end
    calls[body.id] = nil
    local output = body.output
    if type(output) == "table" then
      local ok, encoded = pcall(json.encode, output)
      output = ok and encoded or "(object)"
    end
    local err = tool_protocol.has_error(body)
    if err then output = tostring(body.error) end
    fire_observers(state.tool_end_observers, body.id, output, err, turn_id)
  end

  local function teardown_for_session_end()
    media:reset()
    if restoring_opening() then interrupt_opening_inputs() end
    if state.lead_program.run_id then emit("mag", graph_protocol.kill_run { run_id = state.lead_program.run_id }) end
    release_lead_program()
    state.current_run_id = nil
    state.current_turn   = nil
    state.deferred_queue     = {}
    state.pending_user_inputs = {}
    state.pending_steer       = nil
    state.delivered_runs = {}
    state.delivery_paused = false
    state.conversation:reset()
    state.conversation_id = nil
    state.pending_conversation_create = nil
    state.pending_system_seed = nil
    state.pending_compaction = nil
    state.pending_context_request = nil
    state.pending_model_selection = nil
    emit_idle_state("session-ended")
    nefor.log.info("agentic-loop: sessions.session_end → state cleared", {})
  end

  -- ── public API ────────────────────────────────────────────────────────

  -- Public API (consumed by cli/init.lua + chat surfaces).
  function M.submit(text, opts)
    handle_chat_input_submit({ text = text, submission_id = opts and opts.submission_id })
    return state.current_run_id
  end
  function M.cancel()      cancel() end
  function M.cancel_all()  return cancel_all() end
  function M.set_model(provider, model) set_model(provider, model) end
  function M.model_snapshot() return model_snapshot() end
  function M.set_mode(mode) set_mode(mode) end

  function M.on_stream(fn)
    assert(type(fn) == "function", "on_stream: callback must be a function")
    state.stream_observers[#state.stream_observers + 1] = fn
  end
  function M.on_reasoning(fn)
    assert(type(fn) == "function", "on_reasoning: callback must be a function")
    state.reasoning_observers[#state.reasoning_observers + 1] = fn
  end
  function M.on_tool_start(fn)
    assert(type(fn) == "function", "on_tool_start: callback must be a function")
    state.tool_start_observers[#state.tool_start_observers + 1] = fn
  end
  function M.on_tool_end(fn)
    assert(type(fn) == "function", "on_tool_end: callback must be a function")
    state.tool_end_observers[#state.tool_end_observers + 1] = fn
  end
  -- Relay an accepted root-owned result through the same FIFO as human input.
  -- Idle admission and busy steering retain the same identity, cause and
  -- obligation. Nested results never enter this destination-owner seam.
  -- `completion` shape: { run_id, status = "success"|"failed", output|error }.
  function M.relay_run_completion(completion)
    if state.lead_program.failed or type(completion) ~= "table" then return false end
    local request_ids = RequestLifecycle.copy_ids(completion.request_ids)
    local obligation_id = "delivery:" .. tostring(completion.run_id or envelope.uuid_lite())
    local run_id = completion.run_id
    if type(run_id) == "string" then
      if state.delivered_runs[run_id] then return true end
      state.delivered_runs[run_id] = true
    end
    request_lifecycle:acquire_all(request_ids, obligation_id)
    local deliverable = {}
    for _, request_id in ipairs(request_ids) do
      if not request_lifecycle:is_forced(request_id) then deliverable[#deliverable + 1] = request_id end
    end
    if #request_ids > 0 and #deliverable == 0 then
      request_lifecycle:release_all(request_ids, obligation_id)
      return true
    end
    enqueue(state.deferred_queue, {
      text = format_deferred(completion),
      request_ids = deliverable,
      obligation_id = obligation_id,
    })
    ensure_conversation_id()
    ensure_lead_program_loaded()
    flush_deferred()
    return true
  end

  -- Explicit seam used by lead-workflow's canonical run registry. Obligations
  -- are acquired before an async acknowledgement and released only after result
  -- delivery has transferred to a continuation or an owning actor has settled.
  function M.acquire_request_obligation(request_ids, obligation_id, session_id)
    request_lifecycle:acquire_all(request_ids, obligation_id, session_id)
  end

  function M.settle_request_obligation(request_ids, obligation_id)
    request_lifecycle:release_all(request_ids, obligation_id)
  end

  function M.record_request_outcome(request_ids, status, err)
    request_lifecycle:record_outcome(request_ids, status, err)
  end

  function M.current_request_ids()
    local turn = state.current_turn
    return RequestLifecycle.copy_ids(turn and turn.request_ids or {})
  end

  function M.request_is_failing(request_id)
    return request_lifecycle:is_forced(request_id)
  end

  function M.interrupt_request(request_id)
    if type(request_id) ~= "string" or request_id == "" then return false end
    local changed = request_lifecycle:force(request_id, "interrupted", {
      code = "interrupted",
      message = "request interrupted",
    })
    request_lifecycle:recheck(request_id)
    return changed
  end

  -- MAG authority loss has no canonical run terminal to consume. Request
  -- lifecycle authors only the coarser fact it owns: accepted outcomes are now
  -- unknowable, and its correlated obligations are released.
  function M.mag_authority_lost(err)
    err = err or {
      code = "mag_authority_lost",
      message = "MAG execution authority was lost before accepted work settled",
    }
    release_lead_program()
    state.lead_program.failed = true
    return settle_unknown_requests(err)
  end

  function M.provider_readiness_changed(provider)
    if provider ~= state.config.provider or not provider_ready() then return end
    flush_deferred()
    flush_pending_user_inputs()
  end

  function M.is_ready()
    return loop_ready()
  end

  function M.fail_request(request_id, err)
    if type(request_id) ~= "string" or request_id == "" then return false end
    if not request_lifecycle:force(request_id, "error", err) then return false end

    local retained = {}
    for _, input in ipairs(state.pending_user_inputs) do
      local ids_for_input, matches = {}, false
      for _, id in ipairs(input.submission_ids or {}) do
        if id == request_id then matches = true else ids_for_input[#ids_for_input + 1] = id end
      end
      if matches then request_lifecycle:release(request_id, "input:" .. request_id) end
      if #ids_for_input > 0 then
        input.submission_ids = ids_for_input
        retained[#retained + 1] = input
      end
    end
    state.pending_user_inputs = retained

    local deferred = {}
    for _, entry in ipairs(state.deferred_queue) do
      local retained_ids, matched = {}, false
      for _, id in ipairs(entry.request_ids or {}) do
        if id == request_id then matched = true else retained_ids[#retained_ids + 1] = id end
      end
      if matched then
        request_lifecycle:release(request_id, entry.obligation_id)
      end
      if #retained_ids > 0 or #(entry.request_ids or {}) == 0 then
        entry.request_ids = retained_ids
        deferred[#deferred + 1] = entry
      end
    end
    state.deferred_queue = deferred

    local pending = state.pending_steer
    if pending then
      for _, group in ipairs(pending.groups) do
        for _, id in ipairs(group.request_ids) do
          if id == request_id then
            -- Already accepted by an actor: kill that actor, retain its input
            -- obligation until terminal reconciliation determines insertion.
            if state.current_turn then
              request_lifecycle:acquire(request_id, turn_obligation_id(state.current_turn))
              state.current_turn.request_ids[#state.current_turn.request_ids + 1] = request_id
            end
            kill_active_lead_run()
            break
          end
        end
      end
    end
    local turn = state.current_turn
    if turn ~= nil then
      for _, id in ipairs(turn.request_ids or {}) do
        if id == request_id then kill_active_lead_run(); break end
      end
    end
    cancel_workflow_request(request_id, err)
    request_lifecycle:recheck(request_id)
    return true
  end

  fail_open_requests = function(err)
    for request_id, request in pairs(request_lifecycle.requests) do
      if not request.completed then M.fail_request(request_id, err) end
    end
  end

  -- Capability loss is not an effects-free invocation rejection. Whole requests
  -- fail unknown first; cancellation then asks the surviving MAG authority to stop.
  function M.capability_lost(peer, message)
    fail_open_requests({ code = "capability_lost", authority = peer, outcome = "unknown",
      message = message or "Capability lost; accepted effects are unknown" })
  end

  function M.lead_scoped_id(id)
    local calls, turn = state.lead_program.tool_turns, state.current_turn
    return turn ~= nil and calls ~= nil and calls[id] == turn.turn_id
  end

  function M.set_reasoning_effort(provider, effort) set_reasoning_effort(provider, effort) end

  function M.expect_startup_resume(opening)
    startup_opening = opening
    state.resume_id = opening.resume_id
  end

  function M._teardown_for_session_end() return teardown_for_session_end() end


  -- Disposable read-only cache of conversation-manager's universal messages.
  function M.history() return conversation_history() end

  local input_handler = require("nefor.message_type").receiver {
    [chat_protocol.submitted] = handle_chat_input_submit,
    [chat_protocol.nudged] = function() steer_pending_inputs() end,
    [chat_protocol.cancel_requested] = function(body) cancel(body.drop_queued == true, body.turn_id) end,
    [chat_protocol.interrupt_all] = function(body)
      -- The TUI may have received resume_done while the context query is
      -- still outstanding. Only a successful takeover may cancel that queue.
      if body.session_transition_request_id ~= nil and restoring_opening() then return end
      cancel_all()
    end,
    [session_protocol.model_selected] = handle_chat_model_set,
    [session_protocol.model_selection_ack] = handle_chat_model_set_ack,
    [session_protocol.model_selection_failed] = handle_chat_model_set_failed,
    [session_protocol.reasoning_selected] = handle_chat_reasoning_set,
  }

  local function receive_msg(entry, before_attachment)
    -- Skip per-peer broadcast fan-out entries. The broker (and ncp.lua)
    -- emit ONE entry with origin=plugin/engine and target=nil for the
    -- "logical" envelope, then N more with origin=step and target=<peer>
    -- as the fan-out copies for each ready peer.
    if entry.origin == "step" and entry.target ~= nil then return end

    local ok, decoded = pcall(json_decode.owned, entry.payload)
    if not ok or type(decoded) ~= "table" or type(decoded.body) ~= "table" then return end
    local body = decoded.body
    local kind = body.kind

    local is_history, lane, control = classify(entry, decoded)
    if not entry.historical then historical = is_history end
    if lane then
      media:observe(lane, body, decoded.from)
      if decoded.from == "conversation-manager" and kind == conversation_protocol.fact_rejected.kind then
        local err = media:reject(lane, body)
        if err then nefor.log.error("agentic-loop: image rejection mismatch", err) end
      end
    end
    if entry.historical and (entry.target ~= nil or kind ~= conversation_protocol.fact_recorded.kind) then return end
    -- Engine shutdown — sessions handles persistence; nothing for us.
    if kind == actor_protocol.shutdown.kind then return end

    if kind == conversation_protocol.fact_recorded.kind then
      if decoded.from ~= "conversation-manager" and images.has_acceptance(body) then return end
      local event, err, commit = media:resolve(lane, body)
      if not err then
        err = state.conversation:apply_recorded(event, state.conversation_id, entry.historical or historical)
        if not err and commit then commit() end
      end
      if err then nefor.log.error("agentic-loop: recorded conversation fact rejected", err) end
      return
    end
    if historical then return end

    if kind == conversation_protocol.projection_delta.kind then
      handle_conversation_projection_delta(body)
      return
    end
    if kind == conversation_protocol.context_snapshot.kind then
      local turn = state.current_turn
      if turn and body.request_id == turn.terminal_query then handle_terminal_snapshot(body); return end
      handle_conversation_context_snapshot(body)
      return
    end
    if kind == conversation_protocol.fact_rejected.kind then
      handle_conversation_rejection(body)
      return
    end
    if kind == conversation_protocol.query_rejected.kind then
      handle_conversation_query_rejection(body)
      return
    end

    if control == session_protocol.session_end.kind then
      if not replay.same_session(active_session, body) then return end
      active_session = nil
      state.prepare_requested = false
      state.ready_announced = false
      teardown_for_session_end()
      return
    elseif control == session_protocol.session_start.kind then
      active_session, startup_opening = body, nil
      pending_opening = body.resume_id and body
      state.opening_failed = nil
      state.context_error = nil
      state.resume_id = body.resume_id
      return
    elseif control == session_protocol.transition_failed.kind or control == session_protocol.resume_ended.kind then
      local acquisition_failed = control == session_protocol.transition_failed.kind
        and replay.failed_acquisition(startup_opening, body)
      if not acquisition_failed and not replay.retires_opening(pending_opening, body) then return end
      pending_opening, startup_opening = nil, nil
      if control == session_protocol.transition_failed.kind then
        state.opening_failed = true
        interrupt_opening_inputs()
      else
        state.resume_id = nil
        state.prepare_requested = true
        state.ready_announced = false
        request_context("resume")
      end
      return
    end

    if not before_attachment then
      local handle_input = input_handler(kind)
      if handle_input then handle_input(body); return end
      if kind == chat_protocol.compaction_requested.kind then handle_chat_compaction_request(body); return end
    end

    if kind == ncp_protocol.delivery_failed.kind and decoded.from == "engine" and body.peer == "mag" and body.extent == "none" then
      for _, correlation in ipairs(body.correlations or {}) do
        local rejection = { in_reply_to = correlation.id, message = body.message }
        if correlation.kind == graph_protocol.execute.kind and correlation.id == state.lead_program.run_id then
          handle_execute_rejection(rejection)
        elseif correlation.kind == graph_protocol.host_input.kind then
          handle_host_admission({ run_id = correlation.run_id, in_reply_to = correlation.id, ok = false, error = body.message })
        elseif correlation.kind == graph_protocol.load.kind or correlation.kind == graph_protocol.build.kind then
          handle_lead_program_error(rejection)
        end
      end
      return
    end

    -- Turn-program load handshake.
    if kind == graph_protocol.loaded.kind and decoded.from == "mag" then handle_lead_program_loaded(body); return end
    if kind == graph_protocol.error.kind and decoded.from == "mag" then
      if handle_host_admission({ run_id = state.lead_program.run_id, in_reply_to = body.in_reply_to, ok = false, error = body.message }) then return end
      if body.in_reply_to == state.lead_program.run_id then handle_execute_rejection(body) else handle_lead_program_error(body) end
      return
    end

    -- Turn lifecycle.
    if kind == graph_protocol.run_started.kind and decoded.from == "mag" then handle_mag_run_started(body); return end
    if kind == graph_protocol.host_admitted.kind and decoded.from == "mag" then handle_host_admission(body); return end
    if kind == graph_protocol.host_outcome.kind and decoded.from == "mag" then handle_host_outcome(body); return end
    if kind == graph_protocol.run_result.kind and decoded.from == "mag" then handle_mag_run_result(body); return end

    -- The private read keeps the ordinary start/end pairing. Its terminal
    -- reports only success/failure here; output remains private to MAG.
    if private_read_source and not before_attachment and replay.original_broadcast_step(entry)
        and decoded.type == "event" and decoded.from == private_read_source
        and kind == tool_protocol.pending_result_kind and type(body.id) == "string"
        and type(body.failed) == "boolean" then
      local calls = state.lead_program.tool_turns
      local turn_id = calls and calls[body.id]
      if turn_id then
        calls[body.id] = nil
        fire_observers(state.tool_end_observers, body.id, nil, body.failed, turn_id)
      end
      return
    end

    -- Lead-scoped tool + stream observation.
    if type(kind) == "string" then
      if tool_protocol.has_addressed_kind(kind, tool_protocol.invoke) then handle_gate_invoke(body); return end
      if kind == tool_protocol.result.kind then handle_gate_result(body); return end
    end
  end

  local function configure(settings)
    for _, key in ipairs({ "provider", "sessions_root", "tool_gate", "login_message" }) do
      local value = settings[key]
      if value ~= nil and (type(value) ~= "string" or value == "") then
        return invalid(key .. " must be a non-empty string")
      end
    end
    for _, key in ipairs({ "model", "reasoning_effort", "system" }) do
      local value = settings[key]
      if value ~= nil and type(value) ~= "string" then
        return invalid(key .. " must be a string")
      end
    end
    for _, key in ipairs({ "compose_context", "resolve_model_snapshot", "resolve_provider_readiness" }) do
      if settings[key] ~= nil and type(settings[key]) ~= "function" then
        return invalid(key .. " must be a function")
      end
    end
    local program = settings.lead_program
    local roots, build
    if program ~= nil then
      if type(program) ~= "table" then return invalid("lead_program must be a table") end
      for _, key in ipairs({ "source_dir", "entry" }) do
        local value = program[key]
        if value ~= nil and (type(value) ~= "string" or value == "") then
          return invalid("lead_program." .. key .. " must be a non-empty string")
        end
      end
      local build_err
      build, build_err = mag_workspace.project_build_options(program.project_build)
      if build_err then return invalid("lead_program." .. build_err.message) end
      if program.module_roots ~= nil then
        local input = program.module_roots
        if type(input) ~= "table" or #input == 0 then
          return invalid("lead_program.module_roots must be a non-empty list of non-empty strings")
        end
        roots = {}
        local count = 0
        for key, root in pairs(input) do
          if type(key) ~= "number" or key % 1 ~= 0 or key < 1 or key > #input
              or type(root) ~= "string" or root == "" then
            return invalid("lead_program.module_roots must be a dense list of non-empty strings")
          end
          roots[key] = root
          count = count + 1
        end
        if count ~= #input then return invalid("lead_program.module_roots must be a dense list") end
      end
    end

    if workspace_store == nil or settings.sessions_root ~= nil then
      workspace_store = mag_workspace.new { sessions_root = settings.sessions_root }
    end
    for _, key in ipairs({ "provider", "compose_context", "tool_gate", "login_message",
        "resolve_model_snapshot", "resolve_provider_readiness" }) do
      if settings[key] ~= nil then state.config[key] = settings[key] end
    end
    for _, key in ipairs({ "model", "reasoning_effort", "system" }) do
      local value = settings[key]
      if value and value ~= "" then state.config[key] = value end
    end
    if program then
      state.lead_program.project_build = build
      state.lead_program.source_dir = program.source_dir or state.lead_program.source_dir
      state.lead_program.entry = program.entry or state.lead_program.entry
      state.lead_program.module_roots = roots or state.lead_program.module_roots
    end
    return true
  end

  local configured, err = configure(opts)
  if not configured then return nil, err end
  local initial_provider, initial_gate, initial_login = state.config.provider, state.config.tool_gate, state.config.login_message
  local initial_source, initial_entry = state.lead_program.source_dir, state.lead_program.entry
  M.read_imported = read_imported
  opts = nil


  -- Lifecycle is consumed at the same position as ordinary intake.
  function M.install() end

  M.name        = "agentic-loop"
  M.receive_msg = receive_msg
  M.send_msg    = function(_) end  -- no internal-output translation
  if test_hooks then
    M._internals = {
      configure = configure,
      state = state,
      request_lifecycle = request_lifecycle,
      reset = function()
        state.config = {
          provider = initial_provider,
          tool_gate = initial_gate,
          login_message = initial_login,
          model = nil,
          reasoning_effort = nil,
          system = nil,
          compose_context = nil,
          resolve_model_snapshot = nil,
          resolve_provider_readiness = nil,
        }
        state.pending_model_selection = nil
        state.lead_program = {
          source_dir = initial_source,
          entry = initial_entry,
          module_roots = nil,
          artifact = nil,
          load_id = nil,
        }
        state.conversation:reset()
        state.conversation_id = nil
        state.pending_conversation_create = nil
        state.pending_system_seed = nil
        state.pending_compaction = nil
        state.pending_context_request = nil
        state.prepare_requested = false
        state.ready_announced = false
        state.context_error = nil
        active_session, startup_opening, pending_opening = nil, nil, nil
        state.opening_failed = nil
        state.resume_id = nil
        state.current_run_id = nil
        state.current_turn = nil
        state.deferred_queue = {}
        state.pending_user_inputs = {}
        state.delivered_runs = {}
        state.delivery_paused = false
        state.pending_steer = nil
        state.stream_observers = {}
        state.reasoning_observers = {}
        state.tool_start_observers = {}
        state.tool_end_observers = {}
        request_lifecycle:reset()
        envelope._reset()
      end,
    }
  end

  return M
end

return { new = new }
