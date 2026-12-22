-- The chat's reducer. It takes a message and the screen's state, and returns
-- the next state and what else to do (effects), which frontend/actor.lua does.
--
--   a key or a line of input ─┐
--   a message from the bus   ─┼─> reduce(message, state) ─> state, effects
--   a timer set here earlier ─┘
--
-- A message goes to the function its kind has in `message_handlers`. A key goes
-- to the open popup, the focused sidebar or the transcript, in that order; the
-- tables of keys near the end say what each does, and the help popup is made
-- from them. view.lua draws the state.
--
-- The state is never changed in place: a function returns a copy with its
-- changes. It reads the clock and moves the scroll position through `tui`.

local graph_protocol = require("nefor.graph_protocol")
local tool_protocol = require("nefor.tool_protocol")
local provider_protocol = require("nefor.provider_protocol")
local account_usage = require("nefor.account_usage_protocol")
local conversation_protocol = require("nefor.conversation_protocol")
local approval_protocol = require("nefor.approval_protocol")
local chat_protocol = require("nefor.chat_protocol")
local agentic_loop_protocol = require("nefor.agentic_loop_protocol")
local session_protocol = require("nefor.session_protocol")
local tui_lib = require("libs.tui")
local W       = tui_lib.widget

local common        = require("frontend.chat.common")
local chat_format = require("frontend.chat.chat_format")
local preview_state = require("frontend.chat.preview_state")
local inspector_results = require("frontend.chat.inspector_results")
local run_panel    = require("frontend.chat.run_panel")
local transcript   = require("frontend.chat.transcript")
local conversation_projection = require("frontend.chat.conversation_projection")
local popups       = require("frontend.chat.popups")
local usage_view   = require("frontend.chat.usage_view")
local context_usage = require("nefor.context_usage")
local Entry        = require("frontend.chat.entry")
local tool_display = require("nefor.tool_display")
local workflow_controls = require("frontend.chat.workflow_controls")
local exit_controls = require("frontend.chat.exit_controls")
local queued_input = require("frontend.chat.queued_input")
local retry_notice = require("frontend.retry_notice")
local model_selection = require("frontend.chat.model_selection")
local raw_selector = require("frontend.chat.raw_selector")
local opening_messages = require("frontend.chat.opening_messages")

local shallow_merge = common.shallow_merge
local NIL_SENTINEL  = common.NIL_SENTINEL -- clears a field in a merge
local publish       = common.publish
local format_args   = chat_format.format_args
local M = {}

-- === State ===

-- What the screen holds about its session, before anything has happened in it.
-- A session that ended leaves these values too. Fields that only exist once
-- something happened are cleared.
local function fresh_session()
  return {
    runs = {},
    providers = {},
    usage = {},
    conversation_id = NIL_SENTINEL,
    conversation_projection = conversation_projection.new(),
    instruction_notice_ids = {},
    completed_resume_id = NIL_SENTINEL,
    model_from_history = NIL_SENTINEL,
    model_selected_by_user = NIL_SENTINEL,
    pending_model_selection = NIL_SENTINEL,
  }
end

-- What belongs to the turn in progress and to whatever is open over the
-- transcript. It ends with the session; the transcript itself stays readable.
local function idle_screen()
  return {
    -- The turn. `pending`: something was sent and nothing has come back yet.
    -- `in_flight`: the place of the entry an answer is streaming into.
    pending = false,
    in_flight = NIL_SENTINEL,
    turn_started_at = NIL_SENTINEL,
    active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL,
    last_turn_model = NIL_SENTINEL,
    current_context_tokens = NIL_SENTINEL,
    -- What is open. Questions wait in the queue for the one on screen.
    popup = NIL_SENTINEL,
    popup_queue = {},
    completion = NIL_SENTINEL,
    raw_tool_id = NIL_SENTINEL,
    raw_selector = raw_selector.initial(),
    -- Repeated Esc (workflow_controls.lua) and going back to a prompt.
    last_esc_ms = NIL_SENTINEL,
    escape_token = NIL_SENTINEL,
    escape_count = NIL_SENTINEL,
    pending_rewind = NIL_SENTINEL,
    rewind_notice = NIL_SENTINEL,
  }
end

function M.initial_state(opening)
  return shallow_merge(shallow_merge(shallow_merge({}, fresh_session()), idle_screen()), {
    entries = {},
    input_value = "",
    sidebar_cursor = 1,
    tool_displays = {},
    escape_token_seq = 0,
    exit_token_seq = 0,
    toasts = {},
    -- Set until the session is usable: { operation = "new" or "resume",
    -- session_id, request_id, startup }. /new and /resume set it again.
    opening = opening,
  })
end

-- === Shared by the handlers below ===

-- The prompt widget keeps its state in `value`, `completion` and
-- `history_cursor`; the screen's state holds them next to everything else.
local function prompt_options(state)
  return {
    state = { value = state.input_value, completion = state.completion, history_cursor = state.history_cursor },
    on_change = "input.changed",
    on_submit = "input.submit",
    completions = state.command_completions or {},
    completion_context = state,
    history = function() return state.prompt_history or {} end,
  }
end

local function with_prompt(state, patch)
  return shallow_merge(state, {
    input_value = patch.value, completion = patch.completion, history_cursor = patch.history_cursor,
  })
end

-- Offer a message to the prompt: typing, and the keys of its completion list
-- and of its history. Returns nothing when it isn't for the prompt.
local function prompt_took(msg, state)
  local result = W.prompt.handle(prompt_options(state), msg)
  return result and with_prompt(state, result.state)
end

-- The tool calls `/raw` completes to have changed.
local function refresh_prompt_completion(state)
  if state.completion == nil then return state end
  return with_prompt(state, W.prompt.refresh_completion(prompt_options(state), { value = state.input_value }))
end

local function drop_toasts(state, field, value)
  if value == nil then return state end
  local kept = {}
  for _, toast in ipairs(state.toasts or {}) do
    if toast[field] ~= value then kept[#kept + 1] = toast end
  end
  return shallow_merge(state, { toasts = kept })
end

-- A toast replaces the one shown under the same id. One that belongs to a turn
-- ends with it.
local function add_toast(state, toast)
  state = drop_toasts(state, "id", toast.id)
  local toasts = {}
  for _, shown in ipairs(state.toasts or {}) do toasts[#toasts + 1] = shown end
  toasts[#toasts + 1] = shallow_merge(toast, { started_at_ms = tui.now_ms() })
  return shallow_merge(state, { toasts = toasts })
end

-- Forget toasts and finished workflows whose time on screen is over.
local function prune_expired(state)
  local now = tui.now_ms()
  local runs, toasts = run_panel.prune(state.runs, now), {}
  for _, toast in ipairs(state.toasts or {}) do
    if not W.toast.is_expired(toast, now) then toasts[#toasts + 1] = toast end
  end
  if runs == state.runs and #toasts == #(state.toasts or {}) then return state end
  return shallow_merge(state, { runs = runs, toasts = toasts })
end

local function close_popup(state)
  return shallow_merge(state, { popup = NIL_SENTINEL })
end

local function close_and_flush_lead_unit(state)
  return transcript.flush_graph_results(transcript.close_lead_unit(state))
end

-- === The session ===

local requests = 0

-- Leave for another engine: a new session, or the saved one with this id. The
-- terminal shows the next engine's screen as soon as that one draws.
local function open_session(state, operation, session_id)
  requests = requests + 1
  local request_id = "chat-transition-" .. requests
  return shallow_merge(state, {
    input_value = "",
    completion = NIL_SENTINEL,
    popup = NIL_SENTINEL,
    opening = { operation = operation, session_id = session_id, request_id = request_id },
  }), { { kind = "switch_session", request = { resume = session_id, request_id = request_id } } }
end

local function handle_session_start(msg, state)
  if state.opening then
    state = shallow_merge(state, { completion = NIL_SENTINEL })
    -- A saved session is usable once its rows are read, at resume_done.
    if not msg.from_resume then state = shallow_merge(state, { opening = NIL_SENTINEL }) end
  end
  return shallow_merge(state, { session_id = msg.session_id }), {}
end

local function handle_resume_done(msg, state)
  return shallow_merge(state, { opening = NIL_SENTINEL, completed_resume_id = msg.resume_id }), {}
end

local function handle_session_end(_msg, state)
  state = close_and_flush_lead_unit(state)
  return shallow_merge(shallow_merge(shallow_merge(state, idle_screen()), fresh_session()), {
    session_id = NIL_SENTINEL,
    input_value = "",
    toasts = {},
  }), {}
end

-- The session could not be opened, or could not be left for another one.
function M.opening_failed(state, reason)
  return transcript.push_entry(shallow_merge(state, { opening = NIL_SENTINEL }),
    Entry.error("Session switch failed", reason, true))
end

-- === What others report ===

function M.add_instruction_notice(state, notice)
  local seen = state.instruction_notice_ids
  if seen[notice.notice_id] then return state end
  return transcript.push_entry(
    shallow_merge(state, { instruction_notice_ids = shallow_merge(seen, { [notice.notice_id] = true }) }),
    Entry.agents_md(notice.path, notice.dir or notice.path, notice.text, notice.notice_id))
end

-- The transcript shows the instruction files the lead read, each once. What its
-- subagents read stays out of it.
local function handle_instruction_notice(msg, state)
  if msg.invocation.principal ~= "lead" then return state, {} end
  return M.add_instruction_notice(state, msg), {}
end

-- A prompt given on the command line. What is typed goes through commands.lua.
local function handle_chat_submit(msg, state)
  if msg.text == "" then return state, {} end
  state = shallow_merge(state, { rewind_notice = NIL_SENTINEL, pending_rewind = NIL_SENTINEL, pending = true })
  return queued_input.observe_external_submit(state, msg.text, msg.submission_id), {}
end

-- An error ends the turn it stopped, unless it says otherwise.
local function handle_error_append(msg, state)
  local entry = Entry.error(msg.title or "Something went wrong", msg.message or "The operation failed.", msg.retryable)
  if msg.non_terminal then return transcript.push_entry(state, entry), {} end
  state = shallow_merge(state, { pending = false, turn_started_at = NIL_SENTINEL })
  return transcript.flush_graph_results(transcript.push_entry(state, entry)), {}
end

-- The lead is gone, so what was sent to it will never be answered.
local function handle_request_completed(msg, state)
  if type(msg.error) ~= "table" or msg.error.code ~= "lead_run_ended" then return state, {} end
  local next_state, matched = queued_input.reject(state, msg.request_id)
  if not matched then return state, {} end
  return transcript.push_entry(next_state,
    Entry.error("Lead unavailable", "Lead host has ended; open a new session", false)), {}
end

local function handle_popup(msg, state)
  local v = msg.level or "info"
  return shallow_merge(state, {
    popup = {
      variant = v,
      title   = msg.title or v,
      body    = msg.message or msg.text or "",
      source  = msg.source,
    },
  }), {}
end

local function handle_toast(msg, state)
  return add_toast(state, {
    id = msg.id, text = msg.text or "", level = msg.level or "info", ttl_ms = msg.ttl_ms or 2000,
    turn_id = msg.turn_id,
  }), {}
end

local function handle_graph_result_append(msg, state)
  return transcript.append_graph_result(state,
    Entry.graph_result(
      msg.run_id or "",
      msg.status or "success",
      msg.nodes or {},
      msg.error,
      msg.duration_ms,
      msg.run_name,
      msg.invocation_label,
      msg.invocation_kind)
  ), {}
end

-- === Providers, models and tools ===

local function handle_usage_values(msg, state)
  local usage = shallow_merge(state.usage)
  for _, value in ipairs(msg.values) do usage[value.usage_id] = value.usage end
  local popup = state.popup
  if popup and popup.usage_ids then
    popup = shallow_merge(popup, {
      body = usage_view.popup(popup.usage_ids, usage, state.providers, os.time, os.date) })
  end
  return shallow_merge(state, { usage = usage, popup = popup }), {}
end

local function handle_auth_status(msg, state)
  -- Providers differ in what they call it.
  local status = msg.status or msg.state or "unknown"
  local next_state = model_selection.update_provider(state, msg.provider, {
    status = status, supports_login = msg.supports_login,
  })
  -- Only its own provider can acknowledge a pending selection. Once that is out
  -- of reach, roll the selection back instead of waiting for good.
  return (model_selection.provider_unavailable(next_state, msg.provider, status)), {}
end

-- A provider asked for its models has answered, so the picker lists them again.
local function models_answered(msg, state, next_state)
  local popup = state.popup
  if popup and popup.variant == "model_picker" then
    next_state.popup = shallow_merge(popup, {
      awaiting = shallow_merge(popup.awaiting, { [msg.provider] = NIL_SENTINEL }),
    })
  end
  return next_state, {}
end

local function handle_models_listed(msg, state)
  return models_answered(msg, state, model_selection.listed(state, msg))
end

local function handle_models_list_failed(msg, state)
  return models_answered(msg, state, model_selection.update_provider(state, msg.provider, { list_error = msg.message }))
end

local function handle_model_set_ack(msg, state)
  return model_selection.acknowledge(state, msg), {}
end

local function handle_model_set_failed(msg, state)
  local next_state, rolled_back = model_selection.reject(state, msg)
  if not rolled_back then return state, {} end
  return shallow_merge(next_state, {
    popup = {
      variant = "warning",
      title = "/model",
      body = "`" .. tostring(msg.provider or "?") .. " " .. tostring(msg.model or "?")
        .. "` was not accepted.\n" .. tostring(msg.error or msg.message
          or "The provider rejected the model."),
    },
  }), {}
end

local function handle_reasoning_set_ack(msg, state)
  return shallow_merge(state, {
    provider = msg.provider or state.provider,
    reasoning_effort = msg.effort or msg.reasoning_effort or state.reasoning_effort,
  }), {}
end

-- How each tool's calls are shown. The tool says so itself.
local function handle_tool_register(msg, state)
  local displays = {}
  for _, spec in ipairs(msg.tools or {}) do
    if type(spec.name) ~= "string" or spec.name == "" then
      error("tool.register: tool name must be a non-empty string")
    end
    local ok, err = tool_display.validate(spec.display)
    if not ok then error("tool.register " .. spec.name .. ": " .. tostring(err)) end
    displays[spec.name] = spec.display
  end
  return shallow_merge(state, { tool_displays = displays }), {}
end

local function handle_gate_mode_changed(msg, state)
  return shallow_merge(state, { gate_mode = msg.mode == "normal" and "safe" or msg.mode }), {}
end

-- === Permission questions ===

local function is_question(popup)
  return popup ~= nil and popup.variant == "tool_permission"
end

local function call_text(msg)
  if msg.input_pretty ~= nil then return tostring(msg.input_pretty) end
  if type(msg.args) == "table" then return format_args(msg.args) end
  return msg.args ~= nil and tostring(msg.args) or ""
end

local function handle_permission_requested(msg, state)
  local body = call_text(msg)
  -- The gate says why it is asking (for example which nodes of a workflow
  -- could not be shown to be safe).
  if msg.reason and msg.reason ~= "" then body = msg.reason .. (body ~= "" and "\n\n" .. body or "") end
  local question = { variant = "tool_permission", id = msg.id, tool = msg.tool or msg.name or "?", body = body }
  if not is_question(state.popup) then return shallow_merge(state, { popup = question }), {} end
  local queue = { table.unpack(state.popup_queue) }
  queue[#queue + 1] = question
  return shallow_merge(state, { popup_queue = queue }), {}
end

local function next_question(state)
  local queue = { table.unpack(state.popup_queue) }
  local popup = table.remove(queue, 1)
  return shallow_merge(state, { popup = popup or NIL_SENTINEL, popup_queue = queue })
end

local function answer_question(state, approved)
  return next_question(state), {
    publish(approval_protocol.permission_decided {
      id = state.popup.id, decision = approved and "approve" or "deny",
    }),
  }
end

-- Someone else answered, or nobody needs the answer any more.
local function handle_permission_closed(msg, state)
  if is_question(state.popup) and state.popup.id == msg.id then return next_question(state), {} end
  local queue = {}
  for _, question in ipairs(state.popup_queue) do
    if question.id ~= msg.id then queue[#queue + 1] = question end
  end
  return shallow_merge(state, { popup_queue = queue }), {}
end

-- === Workflows ===
--
-- MAG reports every run, the lead's own included, as `mag.*` messages. Each
-- names its run, so runs that overlap don't mix. run_panel.lua keeps the records
-- the sidebar draws, preview_state.lua what the inspector shows of them.

local function on_run(change)
  return function(msg, state)
    return change(state, msg, tui.now_ms()), {}
  end
end

-- As above, for what an actor received, produced or called: when the
-- inspector is scrolled up, its footer says there is more to see.
local function on_output(change)
  return on_run(function(state, msg, now)
    local next_state, popup = change(state, msg, now), state.popup
    if popup and popup.variant == "node_inspector" and popup.at_end == false
        and next_state.runs[popup.run_id] ~= state.runs[popup.run_id] then
      return shallow_merge(next_state, { popup = shallow_merge(popup, { unseen = true }) })
    end
    return next_state
  end)
end

-- === The conversation ===
--
-- conversation_projection.lua turns what happens in the conversation on screen
-- into small actions. `on_conversation` carries them out, one function each:
-- they change the transcript and what the state says about the turn.

local function display_value(value)
  if type(value) == "string" then return value end
  if value == nil then return "" end
  return nefor.json.encode(value) or tostring(value)
end

-- The compaction still shown as running that `is_it` accepts, and its place.
local function pending_compaction(state, is_it)
  for index, entry in ipairs(state.entries) do
    if entry.kind == "compaction" and entry.status == "pending" and is_it(entry) then return index, entry end
  end
end

-- An entry from /compact shows no request until the conversation records one.
local function of_request(request_id)
  return function(entry) return entry.request_id == nil or entry.request_id == request_id end
end

local function compaction_started(state, compaction)
  local request = { request_id = compaction.request_id }
  local index, entry = pending_compaction(state, of_request(compaction.request_id))
  if not index then return transcript.push_entry(state, Entry.compaction("pending", request)) end
  if entry.request_id == compaction.request_id then return state end
  return transcript.replace_entry(state, index, Entry.compaction("pending", request, entry.submission_id))
end

local function compaction_ended(state, compaction, status)
  -- A retry notice carries the compaction's id and ends with it.
  state = drop_toasts(state, "id", compaction.request_id)
  local index, entry = pending_compaction(state, of_request(compaction.request_id))
  if not index then return transcript.push_entry(state, Entry.compaction(status, compaction)) end
  return transcript.replace_entry(state, index, Entry.compaction(status, compaction, entry.submission_id))
end

-- What was sent but not recorded yet, and compactions still running, stay when
-- the conversation they belong to appears.
local function unrecorded_entries(state)
  local kept = {}
  for _, entry in ipairs(state.entries) do
    local sent = entry.local_id and (entry.local_id == state.pending_user_echo_id or entry.local_id == state.queued_entry_id)
    if sent or (entry.kind == "compaction" and entry.status == "pending") then kept[#kept + 1] = entry end
  end
  return kept
end

-- Put the turn's model and time under its last answer. A turn that never
-- answered gets an empty answer to carry them, unless its answer was taken back:
-- the reason that follows says enough.
local function settle_answer(state, terminal)
  terminal = terminal or {}
  local first = state.active_turn_entry_start or #state.entries + 1
  local function answered(entries)
    for index = first, #entries do
      if entries[index].role == "assistant" then return true end
    end
    return false
  end
  local measured = terminal.model ~= nil or terminal.duration_ms ~= nil
  if state.in_flight or (measured and not answered(state.entries) and not state.turn_discarded_assistant) then
    state = transcript.finalize_assistant(state, nil, terminal.model, terminal.duration_ms)
  end
  if answered(state.entries) then state = transcript.attach_latest_assistant_terminal(state, terminal) end
  return transcript.close_lead_unit(state)
end

local on_conversation = {}

function on_conversation.active_changed(state, action)
  return shallow_merge(state, {
    conversation_id = action.conversation_id,
    current_context_tokens = NIL_SENTINEL,
    entries = unrecorded_entries(state),
    in_flight = NIL_SENTINEL,
    active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL,
    raw_selector = raw_selector.initial(),
    raw_tool_id = NIL_SENTINEL,
    pending_rewind = NIL_SENTINEL,
    rewind_notice = NIL_SENTINEL,
  })
end

function on_conversation.active_cleared(state)
  return shallow_merge(state, {
    conversation_id = NIL_SENTINEL,
    current_context_tokens = NIL_SENTINEL,
    active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL,
  })
end

-- The actions that follow draw the whole conversation again.
function on_conversation.snapshot_reset(state)
  return shallow_merge(close_and_flush_lead_unit(state), {
    entries = {},
    current_context_tokens = NIL_SENTINEL,
    raw_selector = raw_selector.initial(),
    raw_tool_id = NIL_SENTINEL,
  })
end

function on_conversation.rewind_restored(state, action)
  return shallow_merge(state, {
    input_value = action.pending_edit.text or "",
    pending_rewind = NIL_SENTINEL,
    rewind_notice = "Rewound to before this prompt — edit and send to continue",
    pending = false,
    in_flight = NIL_SENTINEL,
    active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL,
    queued_entry_id = NIL_SENTINEL,
    pending_user_echo_id = NIL_SENTINEL,
  })
end

-- The edited prompt was sent.
function on_conversation.rewind_cleared(state)
  return shallow_merge(state, {
    input_value = "",
    rewind_notice = NIL_SENTINEL,
    pending_rewind = NIL_SENTINEL,
  })
end

-- A saved session can end in the middle of a turn. Find where it began.
function on_conversation.restore_open_boundary(state, action)
  local first = #state.entries + 1
  for index, entry in ipairs(state.entries) do
    if entry.turn_id == action.turn_id then first = index; break end
  end
  return shallow_merge(state, { active_turn_id = action.turn_id, active_turn_entry_start = first })
end

function on_conversation.turn_started(state, action)
  if state.active_turn_id == action.turn_id then return shallow_merge(state, { pending = true }) end
  return shallow_merge(state, {
    active_turn_id = action.turn_id,
    active_turn_entry_start = #state.entries + 1,
    pending = true,
    turn_discarded_assistant = NIL_SENTINEL,
  })
end

-- A message of the person's. Usually it is already on screen, put there when
-- it was sent.
function on_conversation.message(state, action)
  if action.text == "" then return state end
  local reconciled, matched = queued_input.reconcile_echo(
    state, action.submission_ids, action.message_id, action.turn_id, action.text)
  if matched then return reconciled end
  return transcript.push_entry(state,
    Entry.bind_canonical(Entry.user(action.text), action.message_id, action.turn_id))
end

function on_conversation.text_delta(state, action)
  return transcript.append_assistant_delta(state, action.text, action.message_id, action.turn_id)
end

function on_conversation.reasoning_delta(state, action)
  return transcript.append_reasoning_delta(state, action.text, action.message_id, action.turn_id)
end

local function measures_shown_model(state, usage)
  return usage.provider == state.provider and (usage.model == nil or usage.model == state.model)
end

function on_conversation.response_usage_updated(state, action)
  local usage = action.response_usage or {}
  if not measures_shown_model(state, usage) then return state end
  return shallow_merge(state, {
    current_context_tokens = context_usage.total(usage.latest_response_usage) or NIL_SENTINEL,
  })
end

function on_conversation.response_usage_restored(state, action)
  local usage = action.response_usage or {}
  local tokens = measures_shown_model(state, usage) and context_usage.total(usage.latest_response_usage)
  return shallow_merge(state, { current_context_tokens = tokens or NIL_SENTINEL })
end

function on_conversation.assistant_completed(state, action)
  local terminal = action.terminal or {}
  state = transcript.finalize_assistant(state, action.text, terminal.model, terminal.duration_ms,
    action.message_id, action.turn_id)
  if type(terminal.usage) == "table" then
    state = transcript.attach_latest_assistant_stats(state,
      terminal.usage.output_tokens or terminal.usage.completion_tokens, terminal.duration_ms)
  end
  local tokens = context_usage.total(terminal.latest_response_usage)
  if tokens and measures_shown_model(state, terminal) then
    state = shallow_merge(state, { current_context_tokens = tokens })
  end
  return state
end

-- What streamed for this message is taken back. The turn may end without any
-- answer, which must then not get an empty one.
function on_conversation.message_discarded(state, action)
  return shallow_merge(transcript.discard_message(state, action.message_id), { turn_discarded_assistant = true })
end

-- While a saved session is read back, a tool call the message made can still
-- find its result in a later row, so it stays open.
function on_conversation.message_interrupted(state, _action, restoring)
  return transcript.close_lead_unit(state, restoring)
end

function on_conversation.tool_started(state, action)
  state = transcript.upsert_tool_call(state, action.exchange_id, action.name, action.arguments,
    (state.tool_displays or {})[action.name], action.turn_id)
  return refresh_prompt_completion(state)
end

function on_conversation.tool_completed(state, action)
  state = transcript.attach_tool_end(state, action.exchange_id, action.output, action.error == true,
    action.completion_delivery)
  return refresh_prompt_completion(transcript.flush_graph_results_if_stable(state))
end

function on_conversation.retry_started(state, action, restoring)
  if restoring then return state end
  local retry = action.retry
  local provenance = retry.provenance or {}
  return (handle_toast({
    -- The provider's own report of this retry may be on screen already.
    id = provenance.request_id or retry.id,
    turn_id = action.turn_id,
    level = "warning",
    text = retry_notice.text(retry.reason, provenance),
    ttl_ms = retry_notice.ttl_ms(provenance),
  }, state))
end

local function interrupted_entry(terminal)
  return Entry.system(display_value(terminal.reason or "interrupted"))
end

local function failed_entry(message)
  return Entry.error("Conversation failed", display_value(message or "The conversation failed."), true)
end

function on_conversation.turn_restored(state, action)
  local terminal = action.terminal or {}
  state = transcript.attach_turn_terminal(state, action.turn_id, terminal)
  if action.status == "interrupted" then return transcript.push_entry(state, interrupted_entry(terminal)) end
  if action.status == "failed" then return transcript.push_entry(state, failed_entry(terminal.error or terminal.message)) end
  return state
end

local function end_turn(state, action)
  state = drop_toasts(state, "turn_id", action.turn_id)
  return shallow_merge(settle_answer(state, action.terminal), {
    active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL,
    turn_discarded_assistant = NIL_SENTINEL,
  })
end

function on_conversation.turn_completed(state, action)
  local model = (action.terminal or {}).model
  return transcript.flush_graph_results_if_stable(
    shallow_merge(end_turn(state, action), { last_turn_model = model }))
end

-- End a turn that gave no answer, and say why.
local function end_turn_with(state, action, entry)
  return transcript.push_entry(transcript.flush_graph_results(end_turn(state, action)), entry)
end

function on_conversation.turn_interrupted(state, action)
  return end_turn_with(state, action, interrupted_entry(action.terminal or {}))
end

function on_conversation.turn_failed(state, action)
  local terminal = action.terminal or {}
  return end_turn_with(state, action, failed_entry(terminal.error or terminal.message))
end

function on_conversation.conversation_failed(state, action)
  return end_turn_with(state, action, failed_entry(action.message))
end

function on_conversation.conversation_interrupted(state)
  return transcript.flush_graph_results(shallow_merge(transcript.close_lead_unit(state), {
    active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL,
  }))
end

function on_conversation.compaction_pending(state, action)
  return compaction_started(state, action.compaction)
end

function on_conversation.compaction_completed(state, action)
  return shallow_merge(compaction_ended(state, action.compaction, "complete"), {
    current_context_tokens = NIL_SENTINEL,
  })
end

function on_conversation.compaction_failed(state, action)
  local failure = action.compaction.error
  local interrupted = type(failure) == "table" and failure.code == "compaction_interrupted"
  return compaction_ended(state, action.compaction, interrupted and "interrupted" or "failed")
end

local function present_conversation(state, projection_state, actions, restoring)
  state = shallow_merge(state, { conversation_projection = projection_state })
  for _, action in ipairs(actions) do
    state = on_conversation[action.kind](state, action, restoring)
  end
  return state
end

local function handle_conversation_event(msg, state)
  if msg.kind == conversation_protocol.fact_recorded.kind then
    state = preview_state.record_call(state, msg.event)
  end
  local projection_state, actions = conversation_projection.reduce(
    state.conversation_projection, msg)
  return present_conversation(state, projection_state, actions), {}
end

local function handle_rewind_rejected(msg, state)
  if not state.pending_rewind or msg.request_id ~= state.pending_rewind.request_id then return state, {} end
  return shallow_merge(state, {
    pending_rewind = NIL_SENTINEL,
    rewind_notice = NIL_SENTINEL,
    popup = {
      variant = "warning",
      title = "Rewind unavailable",
      body = msg.message or (msg.code == "stale_rewind_target"
          and "The conversation changed before this rewind could be applied."
        or "The selected prompt can no longer be rewound."),
    },
  }), {}
end

-- The lead loop refused a /compact before any conversation recorded it, so
-- only the submission id tells which entry it was.
local function handle_compaction_rejected(msg, state)
  local index, entry = pending_compaction(state, function(pending)
    return msg.submission_id ~= nil and pending.submission_id == msg.submission_id
  end)
  if not index then return state, {} end
  return transcript.replace_entry(state, index, Entry.compaction("failed", {
    provider = msg.provider,
    model = msg.model,
    trigger = msg.trigger or entry.trigger,
    error = msg.message,
  }, entry.submission_id)), {}
end

-- A saved session is shown at once (private_switch.lua), in one of two ways: the
-- conversation it ended with, or its rows one by one with workflow results
-- between them.
function M.show_saved_conversation(state, projection_state)
  return present_conversation(state, projection_state, conversation_projection.saved_conversation(projection_state))
end

-- One row of a saved session, on a state of its own: nothing shows yet.
function M.replay_saved_row(state, msg)
  if msg.kind == chat_protocol.graph_result_appended.kind then return (handle_graph_result_append(msg, state)) end
  local projection_state, actions = conversation_projection.replay_saved_fact(state.conversation_projection, msg)
  return present_conversation(state, projection_state, actions, true)
end

-- Show what the replayed rows add up to. They can end in the middle of a turn,
-- which is not made active again.
function M.show_replayed_rows(state, staged)
  staged = transcript.flush_graph_results(staged)
  local entries = {}
  for i, entry in ipairs(staged.entries) do
    if entry.reasoning and entry.reasoning.streaming then entry = Entry.finalize_reasoning(entry) end
    if entry.kind == "tool_call" and entry.output == nil then entry = Entry.mark_historical_unsettled(entry) end
    entries[i] = entry.streaming and Entry.finalize(entry) or entry
  end
  return shallow_merge(state, {
    entries = entries,
    conversation_id = staged.conversation_id or NIL_SENTINEL,
    conversation_projection = staged.conversation_projection,
    raw_selector = staged.raw_selector or raw_selector.initial(),
    current_context_tokens = staged.current_context_tokens or NIL_SENTINEL,
    pending = false, in_flight = NIL_SENTINEL, active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL, turn_started_at = NIL_SENTINEL,
  })
end

-- === Keys ===
--
-- A binding lists the keys it handles (`on`), what it does (`run`) and its lines
-- in the help popup, which is made from these lists. One without `run` is for
-- keys handled elsewhere: by the terminal's text input or another binding.

local function quit(state)
  return state, {
    publish(chat_protocol.interrupt_all {}),
    { kind = "exit" },
  }
end

local function handle_ctrl_c(_msg, state)
  local next_state, decisions = exit_controls.press(state, tui.now_ms())
  local effects = {}
  for _, decision in ipairs(decisions) do
    if decision.kind == "schedule_exit_timeout" then
      effects[#effects + 1] = {
        kind = "dispatch_after", delay_ms = decision.delay_ms,
        body = chat_protocol.exit_timeout { token = decision.token },
      }
    elseif decision.kind == "exit" then
      return quit(next_state)
    end
  end
  return next_state, effects
end

local function handle_exit_timeout(msg, state)
  return exit_controls.timeout(state, msg.token), {}
end

local function handle_toggle_sidebar(_msg, state)
  local showing = not state.show_sidebar
  -- A hidden sidebar can't keep the focus.
  return shallow_merge(state, { show_sidebar = showing, focus = showing and state.focus or "prompt" }), {}
end

-- Tab moves the focus between the prompt and the sidebar, unless it completes
-- what is typed or a popup is open.
local function handle_focus_cycle(msg, state)
  if state.completion then return prompt_took(msg, state) or state, {} end
  if state.popup then return state, {} end
  if state.focus == "sidebar" then return shallow_merge(state, { focus = "prompt" }), {} end
  if not state.show_sidebar then return state, {} end
  -- The last finished workflow has no row any more, but can still be opened.
  local now = tui.now_ms()
  if #run_panel.row_model(state, now) == 0 and not run_panel.recent_completed(state.runs, now) then
    return add_toast(state, { text = "can't focus an empty sidebar", level = "warn", ttl_ms = 2500 }), {}
  end
  return shallow_merge(state, { focus = "sidebar", sidebar_cursor = state.sidebar_cursor or 1 }), {}
end

local function handle_toggle_expand(_msg, state)
  local expanded = not state.expanded_details
  return shallow_merge(state, {
    expanded_details = expanded,
    raw_tool_id = expanded and state.raw_tool_id or NIL_SENTINEL,
  }), {}
end

local function handle_toggle_tool_raw(_msg, state)
  if not state.expanded_details then return state, {} end
  for i = #state.entries, 1, -1 do
    local entry = state.entries[i]
    if entry.kind == "tool_call" then
      return shallow_merge(state, { raw_tool_id = state.raw_tool_id == entry.id and NIL_SENTINEL or entry.id }), {}
    end
  end
  return state, {}
end

local function handle_help_key(_msg, state)
  if state.input_value ~= "" then return state, {} end
  return shallow_merge(state, { popup = { variant = "help" } }), {}
end

local function handle_mouse_selection(msg, state)
  tui.copy_to_clipboard(msg.text)
  return add_toast(state, { text = ("copied %d chars"):format(#msg.text), level = "info", ttl_ms = 4000 }), {}
end

-- Turn what workflow_controls decided into messages and timers.
local function apply_control_decisions(state, decisions)
  local effects = {}
  local function add(effect) effects[#effects + 1] = effect end
  for _, decision in ipairs(decisions) do
    if decision.kind == "schedule_escape_timeout" then
      add { kind = "dispatch_after", delay_ms = decision.delay_ms,
        body = chat_protocol.escape_timeout { token = decision.token } }
    elseif decision.kind == "steer_queued" then
      add(publish(chat_protocol.nudged {}))
    elseif decision.kind == "hard_stop_lead" then
      state = close_and_flush_lead_unit(state)
      add(publish(chat_protocol.cancel_requested { drop_queued = true, turn_id = decision.turn_id }))
    elseif decision.kind == "terminate_all_workflows" then
      add(publish(chat_protocol.workflows_terminate_requested { scope = "all" }))
    elseif decision.kind == "terminate_workflow" then
      add(publish(chat_protocol.workflows_terminate_requested { scope = "one", run_id = decision.run_id }))
      add(publish(graph_protocol.kill_run { run_id = decision.run_id }))
    end
  end
  return state, effects
end

local function handle_escape_timeout(msg, state)
  return apply_control_decisions(workflow_controls.escape_timeout(state, msg.token))
end

-- What /stop does.
function M.stop_turn(state)
  if not state.active_turn_id then return state, {} end
  return apply_control_decisions(workflow_controls.hard_stop_lead(state, state.active_turn_id))
end

-- Esc closes or leaves one thing at a time, in this order: the popup and the
-- notices, the sidebar, the completion list, a recalled prompt. With none of
-- them it counts: a second Esc soon after goes back to an earlier prompt when
-- the lead is idle, and stops the lead when it works (workflow_controls.lua).
local function handle_escape(_msg, state)
  local now = tui.now_ms()
  local popup, count = state.popup, workflow_controls.escape_count(state, now)
  if popup and (popup.variant == "info" or popup.variant == "warning" or popup.variant == "error") then
    return close_popup(state), {}
  elseif popup and popup.variant == "tool_permission" then
    return answer_question(state, false)
  elseif popup and popup.variant == "rewind_picker" then
    -- The second Esc opened this. A third one means to stop everything.
    if count == 2 then
      local stopped, effects = apply_control_decisions(workflow_controls.escape(state, now))
      return close_popup(stopped), effects
    end
    return shallow_merge(state, {
      popup = NIL_SENTINEL, last_esc_ms = NIL_SENTINEL, escape_token = NIL_SENTINEL, escape_count = NIL_SENTINEL,
    }), {}
  elseif popup or #(state.toasts or {}) > 0 then
    return shallow_merge(state, { popup = NIL_SENTINEL, toasts = {} }), {}
  end

  -- The rewind was asked for and can't be taken back; wait for the answer.
  if state.pending_rewind then return state, {} end
  if state.focus == "sidebar" then return shallow_merge(state, { focus = "prompt" }), {} end
  if state.completion then return shallow_merge(state, { completion = NIL_SENTINEL }), {} end
  if state.history_cursor then
    return shallow_merge(state, { input_value = "", history_cursor = NIL_SENTINEL }), {}
  end

  local idle = not state.pending and not state.active_turn_id
  if count == 1 and idle then
    local armed, effects = apply_control_decisions(workflow_controls.arm_rewind(state, now))
    local prompts = state.conversation_projection.user_prompts
    return shallow_merge(armed, { popup = {
      variant = "rewind_picker",
      prompts = prompts,
      cursor = math.max(1, #prompts),
      expected_head = state.conversation_projection.history_head,
    } }), effects
  end
  return apply_control_decisions(workflow_controls.escape(state, now))
end

local keys = {
  { help = { { "Enter", "send message" }, { "Shift+Enter", "insert newline" } } },
  { on = { "key.escape" }, run = handle_escape, help = {
    { "Esc", "steer queued message after current LLM exchange" },
    { "Esc Esc", "rewind when idle; stop lead and restore queued text when active" },
    { "Esc Esc Esc", "stop the active lead turn and all running workflows" },
  } },
  { on = { "key.ctrl_b" }, run = handle_toggle_sidebar, help = { { "Ctrl+B", "toggle sidebar" } } },
  { on = { "key.tab", "key.shift_tab" }, run = handle_focus_cycle,
    help = { { "Tab", "focus sidebar ↔ prompt" } } },
  { on = { "key.ctrl_o" }, run = handle_toggle_expand,
    help = { { "Ctrl+O", "expand/collapse tool calls + reasoning" } } },
  { on = { "key.ctrl_r" }, run = handle_toggle_tool_raw,
    help = { { "Ctrl+R", "reveal raw for latest expanded tool" } } },
  { on = { "key.?", "key.shift_?" }, run = handle_help_key, help = { { "?", "this help (when input empty)" } } },
  { on = { "key.ctrl_c" }, run = handle_ctrl_c, help = { { "Ctrl+C ×2", "quit" } } },
  { on = { "key.ctrl_d" }, run = function(_msg, state) return quit(state) end,
    help = { { "Ctrl+D", "quit" } } },
}

-- The sidebar, once focused with Tab, takes its keys before scrolling does.

-- The wheel moves the sidebar and not its cursor. The next key goes on from the
-- nearest row in sight, instead of jumping back.
local function row_in_sight(rows, cursor, viewport)
  local top, bottom = viewport.offset, viewport.offset + viewport.height
  if rows[cursor].visual_end <= top then
    for i, row in ipairs(rows) do if row.visual_end > top then return i end end
  elseif rows[cursor].visual_start >= bottom then
    for i = #rows, 1, -1 do if rows[i].visual_start < bottom then return i end end
  end
  return cursor
end

local ROWS_MOVED = { ["key.up"] = -1, ["key.down"] = 1, ["key.pageup"] = -10, ["key.pagedown"] = 10 }

local function sidebar_cursor_moved(msg, state, now)
  local rows = run_panel.row_model(state, now)
  if #rows == 0 then return state, {} end
  local cursor = run_panel.clamp_cursor(state.sidebar_cursor, #rows)
  if msg.kind == "key.home" then
    cursor = 1
    tui.scroll_to("sidebar", 0)
  elseif msg.kind == "key.end" then
    cursor = #rows
    tui.scroll_into_view("sidebar")
  else
    local one_row = msg.kind == "key.up" or msg.kind == "key.down"
    if one_row and state.sidebar_viewport then cursor = row_in_sight(rows, cursor, state.sidebar_viewport) end
    cursor = run_panel.clamp_cursor(cursor + ROWS_MOVED[msg.kind], #rows)
  end
  tui.scroll_reveal("sidebar", rows[cursor].visual_start, rows[cursor].visual_end)
  return shallow_merge(state, { sidebar_cursor = cursor }), {}
end

-- Open the inspector: on one node with everything inside it, on a whole run, or
-- on the last finished run when the panel is empty.
local function sidebar_row_opened(_msg, state, now)
  local popup = { variant = "node_inspector" }
  local row = run_panel.selected_row(state, now)
  if not row then
    popup.run_id, popup.completed_archive = run_panel.recent_completed(state.runs, now), true
    if not popup.run_id then return state, {} end
  else
    popup.run_id = row.run_id
    if row.kind == "logical_node" then
      popup.node_path, popup.actor_ids = row.logical_node.path, {}
      for i, member in ipairs(row.logical_node.members) do popup.actor_ids[i] = member.id end
    end
  end
  return shallow_merge(state, { popup = popup }), {}
end

local function sidebar_row_folded(_msg, state, now)
  local row = run_panel.selected_row(state, now)
  if not row or row.kind ~= "logical_node" then return state, {} end
  return run_panel.toggle_fold(state, row.run_id, row.logical_node.key), {}
end

local function sidebar_termination_asked(msg, state, now)
  if msg.kind == "key.X" then
    return shallow_merge(state, { popup = { variant = "terminate_workflow", scope = "all" } }), {}
  end
  local row = run_panel.selected_row(state, now)
  local run = row and row.run_id and state.runs[row.run_id]
  if not run or run.completed_at_ms then return state, {} end
  -- The lead's run lasts the whole session. Stopping it means stopping its turn.
  local turn_id = run.principal == "lead" and state.active_turn_id or nil
  if run.principal == "lead" and not turn_id then return state, {} end
  return shallow_merge(state, { popup = {
    variant = "terminate_workflow", scope = "one", run_id = run.run_id, turn_id = turn_id,
    label = run.run_name or run.run_id,
  } }), {}
end

local sidebar_keys = {
  { on = { "key.up", "key.down", "key.pageup", "key.pagedown", "key.home", "key.end" },
    run = sidebar_cursor_moved, help = { { "↑/↓ PgUp/PgDn Home/End", "move" } } },
  { on = { "key.space" }, run = sidebar_row_opened, help = { { "Space", "view" } } },
  { on = { "key.enter" }, run = sidebar_row_folded, help = { { "Enter", "fold" } } },
  { on = { "key.x", "key.X" }, run = sidebar_termination_asked, help = { { "x/X", "terminate one/all" } } },
  -- handle_escape hands focus back to the prompt.
  { help = { { "Esc", "back" } } },
}

-- Scrolling moves an open popup, or the transcript when none is open.

local function scroll_target(state)
  return state.popup and popups.scroll_key(state.popup.variant) or "transcript"
end

local function scrolled_by_line(msg, state)
  if state.popup == nil then
    local next_state = prompt_took(msg, state)
    if next_state then return next_state, {} end
  end
  tui.scroll_by(scroll_target(state), msg.kind == "key.up" and -1 or 1)
  return state, {}
end

local function scrolled_by_page(msg, state)
  tui.scroll_by(scroll_target(state), msg.kind == "key.pageup" and -10 or 10)
  return state, {}
end

local function scrolled_to_edge(msg, state)
  local target = scroll_target(state)
  if msg.kind == "key.home" then
    tui.scroll_to(target, 0)
    return state, {}
  end
  tui.scroll_into_view(target)
  if state.popup and state.popup.unseen then
    return shallow_merge(state, { popup = shallow_merge(state.popup, { unseen = false }) }), {}
  end
  return state, {}
end

local scroll_keys = {
  { on = { "key.up", "key.down" }, run = scrolled_by_line,
    help = { { "Up / Down", "scroll transcript by one line" } } },
  { on = { "key.pageup", "key.pagedown" }, run = scrolled_by_page,
    help = { { "PgUp / PgDn", "scroll transcript by one page" } } },
  { on = { "key.home", "key.end" }, run = scrolled_to_edge,
    help = { { "Home / End", "jump to top / bottom" } } },
}

local function handlers_for(bindings)
  local handlers = {}
  for _, binding in ipairs(bindings) do
    for _, event in ipairs(binding.on or {}) do
      assert(handlers[event] == nil, "two key bindings handle " .. event)
      handlers[event] = binding.run
    end
  end
  return handlers
end

local sidebar_handlers = handlers_for(sidebar_keys)
local scroll_handlers = handlers_for(scroll_keys)

local function help_rows(bindings)
  local rows = {}
  for _, binding in ipairs(bindings) do
    for _, row in ipairs(binding.help) do rows[#rows + 1] = row end
  end
  return rows
end

-- The key section of the help popup, generated from the bindings above.
function M.key_help()
  local lines = { "Keys:" }
  local function line(label, text)
    lines[#lines + 1] = "  " .. label .. string.rep(" ", 13 - utf8.len(label)) .. text
  end
  for _, row in ipairs(help_rows(keys)) do line(row[1], row[2]) end
  local sidebar = {}
  for _, row in ipairs(help_rows(sidebar_keys)) do sidebar[#sidebar + 1] = row[1] .. " " .. row[2] end
  line("(sidebar)", table.concat(sidebar, " · "))
  for _, row in ipairs(help_rows(scroll_keys)) do line(row[1], row[2]) end
  return table.concat(lines, "\n")
end

-- What a key does while a popup of each variant is open. Returning nothing
-- leaves the key to scrolling. The keys bound above, such as Esc and Ctrl+O,
-- never get here.

local function dismiss_key(kind, state)
  if kind == "key.enter" or kind == "key.q" or kind == "key.Q" then return close_popup(state), {} end
end

-- Move the cursor of a picker over `rows`, or hand the picked row to `pick`.
local function pick_key(msg, state, rows, pick)
  local result = W.picker.handle({
    state = { cursor = state.popup.cursor }, entries = function() return rows end, show_search = false,
  }, msg)
  if result == nil then return state, {} end
  if result.selected and pick then return pick(result.selected) end
  return shallow_merge(state, { popup = shallow_merge(state.popup, result.state) }), {}
end

local popup_keys = {
  info = dismiss_key,
  warning = dismiss_key,
  error = dismiss_key,

  node_inspector = function(kind, state)
    if kind == "key.q" or kind == "key.Q" then return close_popup(state), {} end
  end,

  terminate_workflow = function(kind, state)
    if kind == "key.n" or kind == "key.N" or kind == "key.q" or kind == "key.Q" then
      return close_popup(state), {}
    elseif kind == "key.enter" or kind == "key.y" or kind == "key.Y" then
      return apply_control_decisions(workflow_controls.confirm_termination(close_popup(state), state.popup))
    end
    return state, {}
  end,

  tool_permission = function(kind, state)
    if kind == "key.a" or kind == "key.A" or kind == "key.enter" then
      return answer_question(state, true)
    elseif kind == "key.d" or kind == "key.D" then
      return answer_question(state, false)
    end
  end,

  -- Space is the only key that commits a rewind.
  rewind_picker = function(kind, state, msg)
    local p = state.popup
    if kind ~= "key.space" then return pick_key(msg, state, p.prompts) end
    local selected = p.prompts[p.cursor]
    if selected == nil then return state, {} end
    local request_id = "chat-rewind-" .. require("core.envelope").uuid_lite()
    return shallow_merge(close_popup(state), {
      last_esc_ms = NIL_SENTINEL,
      escape_token = NIL_SENTINEL,
      escape_count = NIL_SENTINEL,
      pending_rewind = { request_id = request_id, conversation_id = state.conversation_id },
      rewind_notice = "Rewinding…",
    }), {
      publish(conversation_protocol.rewind_request {
        request_id = request_id,
        conversation_id = state.conversation_id,
        message_id = selected.message_id,
        expected_head = p.expected_head,
      }),
    }
  end,

  -- Typing filters the list.
  model_picker = function(_kind, state, msg)
    local function rows_of(from)
      local _, rows = popups.model_picker_lines(from)
      return rows
    end
    local rows = rows_of(state)
    local result = W.picker.handle({
      state = { cursor = state.popup.cursor, query = state.popup.query },
      entries = function() return rows end,
      filter = function(entries) return entries end,
    }, msg)
    if result == nil then return nil end
    if result.selected then
      return model_selection.request(close_popup(state), result.selected.provider, result.selected.model)
    end
    local next_state = shallow_merge(state, { popup = shallow_merge(state.popup, result.state) })
    local row = result.state.cursor and rows_of(next_state)[result.state.cursor]
    if row then tui.scroll_reveal(popups.scroll_key("model_picker"), row.visual_start, row.visual_end) end
    return next_state, {}
  end,

  login_picker = function(_kind, state, msg)
    return pick_key(msg, state, state.popup.providers, function(provider)
      local request = state.popup.mode == "logout" and chat_protocol.logout_requested or chat_protocol.login_requested
      return close_popup(state), {
        publish(request { provider = provider.name }),
      }
    end)
  end,

  session_picker = function(_kind, state, msg)
    return pick_key(msg, state, state.popup.sessions, function(saved)
      return open_session(state, "resume", saved.id)
    end)
  end,
}

-- A key without a binding of its own: for the popup, else for the completion
-- list, else for the focused sidebar, else for scrolling.
local function route_key(msg, state)
  local kind = msg.kind
  local on_popup = state.popup and kind:sub(1, 4) == "key." and popup_keys[state.popup.variant]
  if on_popup then
    local next_state, effects = on_popup(kind, state, msg)
    if next_state then return next_state, effects end
  end

  if state.completion then
    local next_state = prompt_took(msg, state)
    if next_state then return next_state, {} end
  end

  if state.focus == "sidebar" and not state.popup then
    local run = sidebar_handlers[kind]
    if run then return run(msg, state, tui.now_ms()) end
  end

  local run = scroll_handlers[kind]
  if run then return run(msg, state) end
  return state, {}
end

-- === Every message ===

local message_handlers = {
  ["input.changed"] = function(msg, state) return prompt_took(msg, state), {} end,
  ["mouse.selection"] = handle_mouse_selection,
  [chat_protocol.exit_timeout.kind] = handle_exit_timeout,
  [chat_protocol.escape_timeout.kind] = handle_escape_timeout,

  [session_protocol.session_start.kind] = handle_session_start,
  [session_protocol.resume_ended.kind] = handle_resume_done,
  [session_protocol.session_end.kind] = handle_session_end,

  [chat_protocol.submitted.kind] = handle_chat_submit,
  [chat_protocol.instruction_notice.kind] = handle_instruction_notice,
  [chat_protocol.error_appended.kind] = handle_error_append,
  [chat_protocol.popup.kind] = handle_popup,
  [chat_protocol.toast.kind] = handle_toast,
  [chat_protocol.graph_result_appended.kind] = handle_graph_result_append,
  [agentic_loop_protocol.request_completed.kind] = handle_request_completed,

  [account_usage.values.kind] = handle_usage_values,
  [chat_protocol.auth_status.kind] = handle_auth_status,
  [chat_protocol.models_listed.kind] = handle_models_listed,
  [chat_protocol.models_list_failed.kind] = handle_models_list_failed,
  [session_protocol.model_selection_ack.kind] = handle_model_set_ack,
  [session_protocol.model_selection_failed.kind] = handle_model_set_failed,
  [session_protocol.reasoning_selection_ack.kind] = handle_reasoning_set_ack,
  [tool_protocol.registered.kind] = handle_tool_register,
  [tool_protocol.mode_changed.kind] = handle_gate_mode_changed,
  [approval_protocol.permission_requested.kind] = handle_permission_requested,
  [approval_protocol.permission_closed.kind] = handle_permission_closed,

  [conversation_protocol.active_changed.kind] = handle_conversation_event,
  [conversation_protocol.fact_recorded.kind] = handle_conversation_event,
  [conversation_protocol.projection_delta.kind] = handle_conversation_event,
  [conversation_protocol.rewind_rejected.kind] = handle_rewind_rejected,
  [chat_protocol.compaction_failed.kind] = handle_compaction_rejected,

  [opening_messages.saved_runs] = on_run(run_panel.restore_terminal),
  [graph_protocol.run_started.kind] = on_run(run_panel.run_started),
  [graph_protocol.nodes_declared.kind] = on_run(run_panel.nodes_declared),
  [graph_protocol.actor_spawned.kind] = on_run(run_panel.actor_spawned),
  [graph_protocol.actor_ready.kind] = on_run(run_panel.actor_ready),
  [graph_protocol.actor_busy.kind] = on_run(run_panel.actor_busy),
  [graph_protocol.actor_idle.kind] = on_run(run_panel.actor_idle),
  [graph_protocol.actor_killed.kind] = on_run(run_panel.actor_killed),
  [graph_protocol.modification_rejected.kind] = on_run(run_panel.modification_rejected),
  [graph_protocol.modification_noop.kind] = on_run(run_panel.modification_noop),
  [graph_protocol.run_complete.kind] = on_run(run_panel.run_complete),
  [graph_protocol.run_failed.kind] = on_run(run_panel.run_failed),

  [graph_protocol.arrival.kind] = on_output(preview_state.arrival),
  [graph_protocol.firing.kind] = on_output(preview_state.firing),
  [graph_protocol.diagnostic.kind] = on_output(preview_state.diagnostic),
  [provider_protocol.invoke_requested.kind] = on_output(preview_state.call_started),
  [provider_protocol.event.kind] = on_output(preview_state.provider_event),
  [tool_protocol.invoke.kind] = on_output(preview_state.call_started),
  [tool_protocol.stream.kind] = on_output(preview_state.tool_event),
  [tool_protocol.result.kind] = on_output(preview_state.tool_event),
  [conversation_protocol.tool_result_reply.kind] = inspector_results.reply,
  [inspector_results.timeout_kind] = inspector_results.timeout,
}

-- The terminal scrolls by itself and says where it is. The sidebar's place
-- matters for its cursor, and the inspector's for whether new output is in
-- sight. Returns nothing when the message says neither.
local function viewport_moved(msg, state)
  local popup = state.popup
  if msg.target_key == "sidebar" and msg.viewport_height then
    local old = state.sidebar_viewport
    if old and old.offset == msg.scroll_y and old.height == msg.viewport_height then return state end
    return shallow_merge(state, { sidebar_viewport = { offset = msg.scroll_y, height = msg.viewport_height } })
  elseif msg.target_key == "popup_node_inspector" and msg.scroll_y_max and popup and popup.variant == "node_inspector" then
    local at_end = msg.scroll_y >= msg.scroll_y_max
    if popup.at_end == at_end and not (at_end and popup.unseen) then return state end
    return shallow_merge(state, {
      popup = shallow_merge(popup, { at_end = at_end, unseen = not at_end and popup.unseen }),
    })
  end
end

-- Rows come and go while the sidebar has the focus. Keep the cursor on a row,
-- and that row in sight.
local function follow_sidebar(before, state, kind)
  if state.focus ~= "sidebar" then return state end
  local row, cursor = run_panel.selected_row(state, tui.now_ms())
  local rows_changed = kind:match("^mag%.") or kind == "key.enter" or before.focus ~= "sidebar"
  if row and rows_changed then tui.scroll_reveal("sidebar", row.visual_start, row.visual_end) end
  if cursor == (state.sidebar_cursor or 1) then return state end
  return shallow_merge(state, { sidebar_cursor = cursor })
end

local function reduce(msg, state, handlers)
  state = prune_expired(state)
  local kind = msg.kind
  if (kind == "scroll" or kind == "mouse.wheel") and msg.scroll_y then
    local moved = viewport_moved(msg, state)
    if moved then return moved, {} end
  end
  -- Anything the person does between two Ctrl+C means they don't want to quit.
  local by_person = kind:sub(1, 4) == "key." or kind:sub(1, 6) == "input." or kind:sub(1, 6) == "mouse."
  if by_person and kind ~= "key.ctrl_c" then state = exit_controls.reset(state) end
  -- A gate's tool calls arrive under its own name: `<gate>.tool.invoke`.
  if tool_protocol.has_addressed_kind(kind, tool_protocol.invoke) then kind = tool_protocol.invoke.kind end

  local next_state, effects = (handlers[kind] or route_key)(msg, state)
  next_state = follow_sidebar(state, next_state, kind)
  next_state = inspector_results.reconcile(state, next_state, effects, msg)
  return transcript.flush_graph_results_if_stable(next_state), effects
end

-- `submit` handles what the person sends from the prompt (commands.lua).
function M.build(options)
  local handlers = handlers_for(keys)
  local function add(kind, handler)
    assert(handlers[kind] == nil, "a key binding and a handler both take " .. kind)
    handlers[kind] = handler
  end
  for kind, handler in pairs(message_handlers) do add(kind, handler) end
  add("input.submit", options and options.submit)
  return function(msg, state) return reduce(msg, state, handlers) end
end

M.exit = quit
M.open_session = open_session

return M
