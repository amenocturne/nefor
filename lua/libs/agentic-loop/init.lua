-- The lead's loop: what reaches the lead and when, and when a request is over.
--
--   a prompt ─────────────┐
--   a workflow's result ──┴─> waiting ──> turn ──> the end of its requests
--                                ^          │
--                                └──────────┘ what the turn never read
--
-- The lead is a MAG graph that runs for the whole session (lead_program.lua).
-- It asks the model, calls tools and records what is said. This actor tells it
-- when to begin a turn, always with everything that waits (waiting.lua). A
-- prompt that comes during a turn waits for the next one. A workflow's result
-- goes into the turn that runs, and so does all that waits with it.
--
-- A turn is over when MAG has reported how it ended and the conversation has
-- recorded that; the two come in either order. A request usually takes more
-- turns than one, so its end is a matter of its own (requests.lua).

local protocol = require("nefor.agentic_loop_protocol")
local chat_protocol = require("nefor.chat_protocol")
local conversation_protocol = require("nefor.conversation_protocol")
local graph_protocol = require("nefor.graph_protocol")
local session_protocol = require("nefor.session_protocol")
local error_value = require("nefor.error")
local result_text = require("nefor.mag_result_text")
local envelope = require("core.envelope")
local ids = require("core.ids")
local json_decode = require("core.json_decode")
local mag_workspace = require("libs.mag-workspace")
local lead_program = require("libs.agentic-loop.lead_program")
local requests_of_session = require("libs.agentic-loop.requests")
local selected_model = require("libs.agentic-loop.selected_model")
local waiting_list = require("libs.agentic-loop.waiting")

local M = {}

local function nonempty(value)
  if type(value) == "string" and value ~= "" then return value end
end

local function new_id(prefix) return prefix .. "-" .. envelope.uuid_lite() end

local function announce(body) envelope.emit_as("agentic-loop", nil, body) end
local function ask_manager(body) envelope.emit_as("agentic-loop", "conversation-manager", body) end
local function tell_screen(body) envelope.emit_as("agentic-loop", "nefor-tui", body) end

-- What the person reads about a turn that failed: the reason as it came, or
-- what to do about it when that is known.
local function describe_failure(reason, login_message)
  local text = reason:lower()
  local function mentions(phrase) return text:find(phrase, 1, true) end
  if mentions("overload") or mentions("temporarily unavailable") then
    return { title = "Provider temporarily unavailable", retryable = true,
      message = "The model provider is overloaded right now. Please try again." }
  elseif mentions("auth not connected") or mentions("login required") then
    return { title = "Login required", message = login_message, retryable = false }
  elseif mentions("semantic_type") or mentions("constructor_id") or mentions("arrival_id") then
    reason = "The agent run failed before producing a usable answer."
  end
  return { title = "Agent run failed", message = reason, retryable = false }
end

-- The type of each option of `M.new`. One with a question mark can be left out.
local OPTIONS = {
  provider = "string", model = "string?", reasoning_effort = "string?", login_message = "string",
  resolve_model_snapshot = "function", resolve_provider_readiness = "function?",
  system = "string?", compose_context = "function?", lead_program = "table",
  sessions_root = "string", current_session_id = "function",
  saved_session = "string?", resume_overrides = "table?",
}

local function option_problem(opts)
  for name, expected in pairs(OPTIONS) do
    local kind, optional = expected:match("^(%a+)(%??)$")
    local value = opts[name]
    if optional == "?" then
      if value ~= nil and type(value) ~= kind then return name .. " must be a " .. kind end
    elseif type(value) ~= kind or value == "" then
      return name .. " is required and must be a " .. kind
    end
  end
end

local function invalid(problem)
  return nil, { code = "invalid_agentic_loop_config", message = "agentic-loop: " .. problem }
end

-- `opts`:
--
--   provider, model, reasoning_effort
--                             what the lead answers with until the person chooses.
--   resolve_model_snapshot    (selection) -> all that a run needs to know of that
--                             model, or nil and why it can't be used.
--   resolve_provider_readiness
--                             (provider) -> { status, message }, where status is
--                             "ready", "pending" or "failed". Only for a config
--                             whose providers can't be used at once; it calls
--                             `provider_readiness_changed` when that changes.
--   login_message             what to do when the provider asks for a login.
--   system, compose_context   the lead's system prompt, and (prompt, { workspace })
--                             -> the prompt with what the config adds to it.
--   lead_program              the program, as lead_program.lua describes it.
--   sessions_root, current_session_id
--                             the folder of all sessions, and () -> the open one.
--   saved_session             the session to wait for before asking for context.
--   resume_overrides          { provider, model, reasoning_effort } to use instead
--                             of what the resumed session used.
function M.new(opts)
  local problem = option_problem(opts)
  if problem then return invalid(problem) end
  local program, program_problem = lead_program.new(opts.lead_program, opts.current_session_id)
  if not program then return invalid(program_problem) end
  local workspaces = mag_workspace.new { sessions_root = opts.sessions_root }

  -- A saved session is "reading" until its rows are, then "asking" which of its
  -- conversations goes on, or has "failed". Prompts wait and nothing begins until
  -- this is nil: the session is open.
  local opening = opts.saved_session and "reading" or nil ---@type string?
  local function restoring() return opening ~= nil and opening ~= "failed" end
  local conversation_id
  local questions = {} -- to the conversation manager: what to do with the answer, by ID

  -- After a stop nothing begins by itself: what waits, waits for a prompt.
  local paused = false
  local relayed = {} -- the workflows whose result is here, so that one counts once

  -- The turn that runs:
  --   id, begin        its ID, and the Begin that MAG was sent.
  --   request_ids      the requests it works on. `holder` is its hold on them.
  --   unrecorded       the messages it was sent and the conversation has not
  --                    recorded. One sent into the turn has its number, `steer`.
  --   has_results      it was sent a workflow's result.
  --   stopping         it is being stopped or has ended, and takes no messages.
  --   refuses_steers   it takes none because MAG refused one.
  --   begun, recorded  the conversation has its first message; its end.
  --   ending           how it ended, once MAG has said so.
  --   lost             why MAG can say no more: the whole program ended.
  local turn

  -- A /compact that has not ended: { submission_id, trigger, request_id }.
  local compaction

  -- A prompt dropped while a saved session opens ends only after that: until then
  -- nobody shows it.
  local requests = requests_of_session.new(announce, opts.current_session_id, restoring)
  local waiting = waiting_list.new(requests)
  local model, deliver_waiting, fail_all

  local function record(fact)
    fact.event_id = new_id("conversation-event")
    fact.conversation_id = conversation_id
    ask_manager(conversation_protocol.fact_append { fact = fact })
  end

  local function record_model(kind)
    local provenance = model.current()
    provenance.surface = "lead"
    record { kind = kind, provenance = provenance }
  end

  local function announce_model()
    -- While resuming, the configured default isn't the session's choice.
    if not opening then announce(protocol.model_in_use(model.current())) end
  end

  model = selected_model.new(opts, function()
    announce_model()
    if conversation_id then record_model("provenance_updated") end
    deliver_waiting()
  end)

  local function system_prompt()
    local base, session_id = nonempty(opts.system), opts.current_session_id()
    if not opts.compose_context or not session_id then return base end
    return nonempty(opts.compose_context(base, { workspace = workspaces.lead_workspace(session_id) }))
  end

  -- The log keeps its order, so all of this can go out at once, and the first
  -- turn comes after it.
  local function open_conversation()
    conversation_id = new_id("conversation")
    record_model("created")
    ask_manager(conversation_protocol.active_set { request_id = new_id("conversation-active"),
      conversation_id = conversation_id })
    local system = system_prompt()
    if not system then return end
    local message_id = conversation_id .. ":system"
    record { kind = "message_started", message_id = message_id, role = "system" }
    record { kind = "content_chunk_appended", message_id = message_id, chunk = { kind = "text", data = system } }
    record { kind = "message_completed", message_id = message_id, completion = {} }
  end

  -- A session gets its conversation and its lead with the first thing that
  -- waits for them.
  local function prepare_lead()
    if opening then return end
    if not conversation_id then open_conversation() end
    program.load()
  end

  local function ask_about_conversation(prefix, question, on_answer)
    question.request_id = new_id(prefix)
    questions[question.request_id] = on_answer
    ask_manager(conversation_protocol.context_request(question))
  end

  local function manager_answered(body)
    local on_answer = body.request_id and questions[body.request_id]
    if not on_answer then return end
    questions[body.request_id] = nil
    on_answer(body)
  end

  local function fail_waiting(code, shown)
    waiting.fail { code = code, message = shown.message }
    tell_screen(chat_protocol.error_appended(shown))
  end

  -- Whether the provider can be used. Once it has failed, so has all that waits.
  local function provider_ready()
    if not opts.resolve_provider_readiness then return true end
    local provider = opts.resolve_provider_readiness(model.current().provider)
    if provider.status == "failed" and waiting.any() then
      fail_waiting("provider_unavailable", { title = "Selected provider unavailable",
        message = provider.message, retryable = false })
    end
    return provider.status == "ready"
  end

  local function work_on(request_ids)
    local count = #turn.request_ids
    requests.add_ids(turn.request_ids, request_ids)
    if count ~= #turn.request_ids then announce(protocol.turn_requests { request_ids = turn.request_ids }) end
    requests.hold(request_ids, turn.holder)
  end

  local function begin_turn(snapshot)
    local id = ids.mint_chat_run_id()
    turn = { id = id, holder = "turn:" .. id, request_ids = {}, unrecorded = waiting.take() }
    for _, message in ipairs(turn.unrecorded) do
      work_on(message.request_ids)
      -- If the turn fails before the conversation has the messages, a prompt fails
      -- with it. A result comes back: its work is done, and the next turn reads it.
      if message.source == "person" then waiting.settled(message) else turn.has_results = true end
    end
    turn.begin = program.begin(id, turn.unrecorded, snapshot)
  end

  -- Sends all that waits into the turn. The lead reads it with the results of
  -- its tools, or after its answer, as one more round.
  local function steer_waiting()
    if not turn or turn.stopping or turn.recorded or turn.refuses_steers or not waiting.any() then return end
    local messages = waiting.take()
    local number = program.steer(turn.id, messages)
    for _, message in ipairs(messages) do
      message.steer = number
      turn.has_results = turn.has_results or message.source == "result"
      turn.unrecorded[#turn.unrecorded + 1] = message
    end
  end

  -- Moves on as far as is possible now. Everything that could have held up what
  -- waits calls this when it ends.
  function deliver_waiting()
    if opening or paused then return end
    if turn then
      -- Once a turn has a result, prompts don't wait for the next one either: the
      -- lead reads everything in the order it came.
      if turn.has_results or waiting.any("result") then steer_waiting() end
      return
    end
    local phase = program.phase
    if compaction or phase ~= "loaded" and phase ~= "running" or not provider_ready() then return end
    -- A program that is loaded starts even when nothing waits yet.
    if phase == "running" and not waiting.any() then return end
    local snapshot, unusable = model.snapshot()
    if not snapshot then
      if waiting.any() then
        fail_waiting("model_unavailable", { title = "Lead model unavailable", message = unusable, retryable = true })
      end
    elseif phase == "loaded" then
      program.start(snapshot, conversation_id)
    else
      begin_turn(snapshot)
    end
  end

  local function close_turn()
    local closed, ending = turn, turn.ending
    turn = nil
    announce(protocol.turn_requests { request_ids = {} })
    program.taken(closed.begin.occurrence)

    local unread_results = false
    for _, message in ipairs(closed.unrecorded) do
      if not message.steer and #message.items > 0 then unread_results = true end
    end
    waiting.put_back(closed.unrecorded)
    -- Whatever kept the turn from beginning would stop the next one too.
    if unread_results and not waiting.any("person") then paused = true end

    if closed.lost and ending.error == closed.lost and (closed.begun or closed.recorded) then
      local message = closed.lost.message
      ending = { status = "error", error = { code = "failed", message = message },
        shown = describe_failure(message, opts.login_message) }
    end
    if ending.shown then tell_screen(chat_protocol.error_appended(ending.shown)) end
    nefor.log.info("agentic-loop: a turn ended", { turn_id = closed.id, status = ending.status, error = ending.error })
    requests.finish(closed.request_ids, ending.status, ending.answer, ending.error)
    requests.release(closed.request_ids, closed.holder)

    -- After a stop the person has the next word.
    if ending.status ~= "interrupted" or waiting.any("person") then deliver_waiting() end
    if closed.lost then fail_all(closed.lost) end
  end

  -- `ending`: { status, answer, error, shown }, where `shown` is what the person
  -- reads about it.
  local function turn_ended(ending)
    turn.ending, turn.stopping = ending, true
    if turn.recorded then return close_turn() end
    -- The conversation may be about to record the end, or it never will: a turn
    -- cancelled before it began leaves nothing. The manager reads the log in
    -- order, so by its answer to this we have seen all there is.
    local id = turn.id
    ask_about_conversation("lead-terminal", { conversation_id = conversation_id, turn_id = id, view = "deliveries" },
      function()
        if turn and turn.id == id then close_turn() end
      end)
  end

  local function turn_reported(body)
    if not turn or body.run_id ~= program.run_id or body.packet.occurrence ~= turn.begin.occurrence then return end
    local report = body.packet.value
    local result = report.value
    if report.constructor == "Cancelled" then
      turn_ended { status = "interrupted", error = { code = "interrupted", message = "request interrupted" } }
    elseif result.constructor == "Ok" then
      turn_ended { status = "success", answer = result.value }
    else
      local shown = describe_failure(result.value.reason.value.message, opts.login_message)
      turn_ended { status = "error", error = { code = "agent_error", message = shown.message }, shown = shown }
    end
  end

  local function turn_recorded(change)
    if not turn or change.turn_id ~= turn.id then return end
    turn.recorded = true
    if turn.ending then close_turn() end
  end

  local function message_recorded(change)
    local recorded = change.message or change.completed_text_message
    for i, message in ipairs(turn and turn.unrecorded or {}) do
      if message.id == recorded.delivery_id then
        table.remove(turn.unrecorded, i)
        turn.begun = true
        work_on(message.request_ids)
        return waiting.settled(message)
      end
    end
  end

  local function cancel_turn()
    if not turn or turn.stopping then return end
    turn.stopping = true
    program.cancel(turn.id)
  end

  -- MAG refused an input, and with it everything sent after that one.
  local function input_refused(body)
    local inputs = program.take_refused(body.in_reply_to)
    if not inputs then return end
    local reason = tostring(body.error)

    -- What was meant for this turn waits for the next one.
    local back, unrecorded = {}, {}
    for _, message in ipairs(turn and turn.unrecorded or {}) do
      local list = message.steer and message.steer >= inputs[1].number and back or unrecorded
      list[#list + 1] = message
    end
    if #back > 0 then
      turn.unrecorded, turn.refuses_steers = unrecorded, true
      waiting.put_back(back)
    end

    for i, input in ipairs(inputs) do
      local kind = input.constructor
      -- An input for a turn that is over is not needed any more.
      local needed = turn and input.value.turn_id == turn.id and not turn.ending and not turn.recorded
      if needed and i > 1 and kind ~= "Steer" then
        program.send_again(input)
      elseif needed and kind == "Begin" then
        turn.ending = { status = "error", error = { code = "execute_rejected", message = reason },
          shown = { title = "Lead execution rejected", message = reason, retryable = true } }
        close_turn()
      elseif needed and kind == "Cancel" then
        turn.stopping = false
        tell_screen(chat_protocol.error_appended { title = "Stop rejected", message = reason, retryable = true })
      end
    end
    deliver_waiting()
  end

  -- Drops the prompts that the lead has not read.
  local function drop_prompts(code, message)
    local steered = {}
    for _, sent in ipairs(turn and turn.unrecorded or {}) do
      if sent.steer then steered[#steered + 1] = sent end
    end
    waiting.drop_prompts(steered, { code = code, message = message })
  end

  -- Stops the turn. With `turn_id` it is meant for that turn only.
  local function cancel(drop_waiting, turn_id)
    if turn_id and (not turn or turn.id ~= turn_id or turn.recorded) then return end
    paused = true
    if drop_waiting or not turn then drop_prompts("interrupted", "Queued request was cancelled") end
    cancel_turn()
  end

  -- Stops everything. MAG interrupts whatever the lead's run does at the moment,
  -- and the run goes on to its next turn.
  local function cancel_all()
    paused = true
    if turn then
      turn.stopping = true
      envelope.emit_as("agentic-loop", "mag", graph_protocol.interrupt_run { run_id = program.run_id })
    end
    drop_prompts("interrupted", "Queued request was cancelled")
  end

  local function turn_works_on(id)
    for _, list in ipairs(turn and { turn, table.unpack(turn.unrecorded) } or {}) do
      for _, other in ipairs(list.request_ids) do
        if other == id then return true end
      end
    end
    return false
  end

  local function fail_request(id, failure)
    if not requests.stop(id, "error", failure) then return false end
    waiting.drop(id)
    -- It ends with the turn: until then the lead can still act on it.
    if turn_works_on(id) then
      work_on { id }
      cancel_turn()
    end
    announce(protocol.request_failed { request_id = id, error = failure })
    return true
  end

  function fail_all(failure)
    for _, id in ipairs(requests.all_open()) do fail_request(id, failure) end
  end

  local function program_failed(body)
    local message = tostring(body.message)
    if program.load_failed(body) then
      tell_screen(chat_protocol.error_appended { title = "Lead program failed to compile", message = message,
        retryable = true })
      fail_all { code = "lead_program_failed", message = message }
    elseif program.start_refused(body) then
      fail_all { code = "lead_execute_rejected", message = message }
    end
  end

  local function program_ended(body)
    if not program.ended(body) then return end
    local lost = { code = "lead_run_ended", message = tostring(body.error or body.status) }
    if not turn then return fail_all(lost) end
    turn.lost = lost
    if not turn.ending then turn_ended { status = "error", error = lost } end
  end

  -- The chat shows a /compact at once and waits for its end. When it gets as far
  -- as the conversation, that end is recorded there. Until then it is this.
  local function refuse_compaction(asked, message)
    local current = model.current()
    tell_screen(chat_protocol.compaction_failed { submission_id = asked.submission_id, trigger = asked.trigger,
      provider = current.provider, model = current.model, message = message })
  end

  local function compaction_over()
    compaction = nil
    deliver_waiting()
  end

  local function compact(body)
    local asked = { submission_id = nonempty(body.submission_id), trigger = body.trigger or "manual" }
    if compaction or restoring() then
      return refuse_compaction(asked, "conversation context operation is already in progress")
    elseif turn then
      return refuse_compaction(asked, "cannot compact context while a lead turn is running")
    elseif not conversation_id then
      return refuse_compaction(asked, "nothing to compact")
    end
    local snapshot, unusable = model.snapshot()
    if not snapshot then return refuse_compaction(asked, unusable) end

    compaction = asked
    asked.request_id = new_id("conversation-compaction")
    -- How much can be compacted is the manager's to say: a tool call stays
    -- together with its result.
    ask_about_conversation("conversation-context", { conversation_id = conversation_id, view = "model" }, function(answer)
      local context = answer.context
      if context.safe_history_cutoff == 0 then
        refuse_compaction(asked, context.history_length == 0 and "nothing to compact"
          or "canonical context is unavailable or has no safe compaction prefix")
        return compaction_over()
      end
      ask_manager(conversation_protocol.context_compact_request {
        request_id = asked.request_id, conversation_id = conversation_id, trigger = "manual",
        provider = snapshot.provider, model = snapshot.model, provider_options = snapshot.provider_options,
        epoch_id = context.policy_state.epoch_id, history_id = context.history_id,
        context_watermark = context.watermark, history_cutoff = context.safe_history_cutoff,
      })
    end)
  end

  -- The conversation went on between the manager's answer and our request.
  local function fact_rejected(body)
    if not compaction or body.event_id ~= "compaction:" .. compaction.request_id .. ":requested" then return end
    refuse_compaction(compaction,
      error_value.display(body, "context_compaction_rejected", "context compaction rejected"))
    compaction_over()
  end

  local function compaction_recorded(change)
    if compaction and change.request_id == compaction.request_id then compaction_over() end
  end

  local changes = {
    message_completed = message_recorded,
    turn_completed = turn_recorded, turn_failed = turn_recorded, turn_interrupted = turn_recorded,
    context_compaction_completed = compaction_recorded, context_compaction_failed = compaction_recorded,
    -- The person goes back to an earlier prompt. What waited belongs to the
    -- conversation they left.
    rewind_committed = function()
      paused = true
      drop_prompts("conversation_rewound", "Queued request was dropped by rewind")
    end,
  }

  local function conversation_changed(body)
    if not conversation_id or body.conversation_id ~= conversation_id or type(body.change) ~= "table" then return end
    local follow = changes[body.change.kind]
    if follow then follow(body.change) end
  end

  local function saved_session_read(body)
    if body.session_id ~= opts.saved_session or opening ~= "reading" then return end
    opening = "asking"
    ask_about_conversation("conversation-context", { scope = "active_lead", view = "model" }, function(answer)
      opening = nil
      conversation_id = answer.conversation_id
      model.restore(answer.last_generation)
      announce_model()
      prepare_lead()
      deliver_waiting()
      requests.settle()
    end)
  end

  local function session_not_opened(body)
    if body.session_id ~= opts.saved_session or opening ~= "reading" then return end
    opening = "failed"
    drop_prompts("interrupted", "Session reconstruction did not complete")
    requests.settle()
  end

  local function submit(body)
    local text, id = nonempty(body.text), nonempty(body.submission_id)
    if not text and not id then return end
    id = id or new_id("submission")
    if not requests.add(id) then return end
    local function refuse(code, message)
      requests.finish({ id }, "error", nil, { code = code, message = message })
    end
    if not text then return refuse("invalid_prompt", "A prompt needs text") end
    if program.phase == "over" then return refuse("lead_run_ended", "Lead host has ended; open a new session") end

    paused = false
    waiting.add("person", text, { id }, "input:" .. id)
    if opening == "failed" then return drop_prompts("interrupted", "Queued request was cancelled") end
    prepare_lead()
    if provider_ready() then deliver_waiting() end
  end

  -- What the person says to the turn that runs. Without text, it is what waits.
  local function nudge(body)
    if body.text == nil then return steer_waiting() end
    local text = nonempty(body.text)
    if text and turn and not turn.stopping and not turn.recorded then
      program.steer(turn.id, { { text = text, request_ids = {} } })
    end
  end

  -- `result`: { run_id, run_name, request_ids, status, output, error }, where
  -- status is "success" or "failed".
  local function relay(result)
    if program.phase == "over" or relayed[result.run_id] then return end
    relayed[result.run_id] = true
    local all, wanting = result.request_ids or {}, {}
    for _, id in ipairs(all) do
      if not requests.is_stopped(id) then wanting[#wanting + 1] = id end
    end
    -- Nobody waits for the result of work whose every request was stopped.
    if #all > 0 and #wanting == 0 then return end
    waiting.add("result", result_text.format_deferred(result), wanting, "delivery:" .. result.run_id)
    prepare_lead()
    deliver_waiting()
  end

  local function interrupt(id)
    requests.stop(id, "interrupted", { code = "interrupted", message = "request interrupted" })
  end

  local function stop_requests(body)
    for _, id in ipairs(body.request_ids) do
      if not requests.is_stopped(id) then
        if body.error then fail_request(id, body.error) else interrupt(id) end
      end
    end
    if not body.error then cancel() end
  end

  -- The next turn must hold the requests before the workflow lets them go.
  local function workflow_ended(body)
    if body.failure then requests.workflow_failed(body.request_ids, body.failure.status, body.failure.error) end
    if body.interrupt then
      for _, id in ipairs(body.request_ids) do interrupt(id) end
    elseif body.for_lead then
      relay(body)
    end
    requests.release(body.request_ids, "run:" .. body.run_id)
  end

  -- No more turns will report their end.
  local function mag_lost(body)
    program.lost()
    if turn then announce(protocol.turn_requests { request_ids = {} }) end
    turn = nil
    waiting.clear()
    requests.end_all { code = "mag_authority_lost", authority = "mag", outcome = "unknown", message = body.message }
  end

  local handlers = {
    [chat_protocol.surface_ready.kind] = announce_model,
    [protocol.stop_requests.kind] = stop_requests,
    [protocol.mag_lost.kind] = mag_lost,
    [protocol.capability_lost.kind] = function(body)
      fail_all { code = "capability_lost", authority = body.authority, outcome = "unknown",
        message = body.message or "Capability lost; accepted effects are unknown" }
      -- Request failures must reach the workflows before the blanket stop.
      if body.interrupt_workflows then announce(protocol.interrupt_workflows {}) end
    end,
    [protocol.workflow_started.kind] = function(body) requests.hold(body.request_ids, "run:" .. body.run_id) end,
    [protocol.workflow_ended.kind] = workflow_ended,
    [protocol.undeliverable.kind] = function(body) requests.workflow_failed(body.request_ids, "error", body.error) end,
    [chat_protocol.submitted.kind] = submit,
    [chat_protocol.nudged.kind] = nudge,
    [chat_protocol.cancel_requested.kind] = function(body) cancel(body.drop_queued == true, body.turn_id) end,
    [chat_protocol.interrupt_all.kind] = cancel_all,
    [chat_protocol.compaction_requested.kind] = compact,
    [session_protocol.session_start.kind] = saved_session_read,
    [session_protocol.transition_failed.kind] = session_not_opened,
    [session_protocol.model_selected.kind] = model.ask,
    [session_protocol.model_selection_ack.kind] = model.accepted,
    [session_protocol.model_selection_failed.kind] = model.refused,
    [session_protocol.reasoning_selected.kind] = model.set_effort,
    [conversation_protocol.projection_delta.kind] = conversation_changed,
    [conversation_protocol.context_snapshot.kind] = manager_answered,
    [conversation_protocol.fact_rejected.kind] = fact_rejected,
    [graph_protocol.loaded.kind] = function(body) if program.loaded(body) then deliver_waiting() end end,
    [graph_protocol.run_started.kind] = function(body) if program.started(body) then deliver_waiting() end end,
    [graph_protocol.error.kind] = program_failed,
    [graph_protocol.host_outcome.kind] = turn_reported,
    [graph_protocol.host_rejected.kind] = input_refused,
    [graph_protocol.run_result.kind] = program_ended,
  }

  local actor = { name = "agentic-loop" }

  function actor.receive_msg(entry)
    -- A message addressed to one peer is that peer's.
    if entry.target then return end
    local message = json_decode.shared(entry.payload)
    local handle = type(message) == "table" and type(message.body) == "table" and handlers[message.body.kind]
    if handle then handle(json_decode.owned(entry.payload).body) end
  end

  function actor.submit(text, options)
    submit { text = text, submission_id = options and options.submission_id }
  end

  actor.model_snapshot = model.current

  -- Whether the lead takes prompts.
  function actor.is_ready() return not opening and not compaction end

  function actor.provider_readiness_changed(provider)
    if provider == model.current().provider and provider_ready() then deliver_waiting() end
  end

  return actor
end

return M
