-- The chat's reducer. It takes a message and the state of the screen, and returns the next
-- state and what else to do (effects), which frontend/actor.lua does.
--
--   a key or a line of input ─┐
--   a message from the bus   ─┼─> reduce(message, state) ─> state, effects
--   a timer set here earlier ─┘
--
-- A key goes to keys.lua. Any other message goes to the function its kind has in `on`, at the
-- end of this file. state.lua lists what the state holds, and view.lua draws it.
--
-- The state is never changed in place: a function returns a copy with its changes. The only
-- thing it reads from outside is the clock (clock.lua).
local graph_protocol = require("nefor.graph_protocol")
local tool_protocol = require("nefor.tool_protocol")
local provider_protocol = require("nefor.provider_protocol")
local account_usage = require("nefor.account_usage_protocol")
local approval_protocol = require("nefor.approval_protocol")
local conversation_protocol = require("nefor.conversation_protocol")
local chat_protocol = require("nefor.chat_protocol")
local agentic_loop_protocol = require("nefor.agentic_loop_protocol")
local session_protocol = require("nefor.session_protocol")
local tool_display = require("nefor.tool_display")
local toast_widget = require("libs.tui.widget.toast")
local common = require("frontend.chat.common")
local message_text = require("frontend.chat.chat_format").message_text
local clock = require("frontend.chat.clock")
local conversation = require("frontend.chat.conversation")
local Entry = require("frontend.chat.entry")
local escape = require("frontend.chat.escape")
local inspector_popup = require("frontend.chat.inspector_popup")
local inspector_state = require("frontend.chat.inspector_state")
local keys = require("frontend.chat.keys")
local model_selection = require("frontend.chat.model_selection")
local opening = require("frontend.chat.opening")
local opening_messages = require("frontend.chat.opening_messages")
local prompt = require("frontend.chat.prompt")
local questions = require("frontend.chat.questions")
local queued_input = require("frontend.chat.queued_input")
local quit = require("frontend.chat.quit")
local runs = require("frontend.chat.runs")
local sidebar = require("frontend.chat.sidebar")
local toasts = require("frontend.chat.toasts")
local transcript = require("frontend.chat.transcript")
local usage_view = require("frontend.chat.usage_view")
local with = common.with
local NONE = common.NONE

local M = {}

-- === The transcript and the popups ===

-- The transcript shows the instruction files the lead read, each once. What its subagents
-- read stays out of it.
local function instruction_file_read(msg, state)
  if msg.invocation.principal ~= "lead" then return state, {} end
  return transcript.add_instruction_file(state, msg), {}
end

-- A prompt given on the command line. What is typed goes through commands.lua.
local function prompt_submitted(msg, state)
  if msg.text == "" then return state, {} end
  state = with(state, { rewind_notice = NONE, rewind_request = NONE, awaiting_answer = true })
  return queued_input.observe_external_submit(state, msg.text, msg.submission_id), {}
end

-- An error ends the turn it stopped, unless it says otherwise.
local function error_came(msg, state)
  local entry = Entry.error(message_text(msg.title) or "Something went wrong",
    message_text(msg.message) or "The operation failed.", msg.retryable)
  if msg.non_terminal then return transcript.push_entry(state, entry), {} end
  state = with(state, { awaiting_answer = false, turn_started_at = NONE })
  return transcript.flush_graph_results(transcript.push_entry(state, entry)), {}
end

-- The lead is gone, so what was sent to it will never be answered.
local function request_completed(msg, state)
  if type(msg.error) ~= "table" or msg.error.code ~= "lead_run_ended" then return state, {} end
  local next_state, was_sent = queued_input.reject(state, msg.request_id)
  if not was_sent then return state, {} end
  return transcript.push_entry(next_state,
    Entry.error("Lead unavailable", "Lead host has ended; open a new session", false)), {}
end

local function workflow_ended(msg, state)
  return transcript.append_graph_result(state, Entry.graph_result(msg)), {}
end

-- A toast's level is called "warn".
local POPUP_LEVEL = { info = "info", warning = "warning", warn = "warning", error = "error" }

local function popup_asked(msg, state)
  local level = POPUP_LEVEL[msg.level] or "info"
  return with(state, { popup = {
    variant = level, title = message_text(msg.title) or level,
    body = message_text(msg.message or msg.text) or "", source = msg.source,
  } }), {}
end

local function toast_asked(msg, state)
  return toasts.add(state, {
    id = msg.id, text = message_text(msg.text) or "", level = msg.level or "info", ttl_ms = msg.ttl_ms or 2000,
    turn_id = msg.turn_id,
  }), {}
end

-- === Providers, models and tools ===

local function usage_answered(msg, state)
  local usage = with(state.usage, {})
  for _, value in ipairs(msg.values) do usage[value.usage_id] = value.usage end
  local popup = state.popup
  if popup and popup.usage_ids then
    popup = with(popup, { body = usage_view.popup(popup.usage_ids, usage, state.providers, os.time, os.date) })
  end
  return with(state, { usage = usage, popup = popup }), {}
end

local function auth_changed(msg, state)
  -- Providers differ in what they call it.
  local status = msg.status or msg.state or "unknown"
  state = model_selection.update_provider(state, msg.provider, { status = status, supports_login = msg.supports_login })
  -- Only its own provider can confirm a model that was asked for. Once that is out of
  -- reach, go back to the last model instead of waiting for good.
  return model_selection.provider_unavailable(state, msg.provider, status), {}
end

-- A provider asked for its models has answered, so the picker lists them again.
local function picker_answered(state, provider)
  local popup = state.popup
  if not popup or popup.variant ~= "model_picker" then return state end
  return with(state, { popup = with(popup, { awaiting = with(popup.awaiting, { [provider] = NONE }) }) })
end

local function models_listed(msg, state)
  return picker_answered(model_selection.listed(state, msg), msg.provider), {}
end

local function models_list_failed(msg, state)
  state = model_selection.update_provider(state, msg.provider, { list_error = msg.message })
  return picker_answered(state, msg.provider), {}
end

local function model_accepted(msg, state)
  return model_selection.acknowledge(state, msg), {}
end

local function model_refused(msg, state)
  local next_state, was_asked = model_selection.reject(state, msg)
  if not was_asked then return state, {} end
  local model = ("%s %s"):format(msg.provider or "?", msg.model or "?")
  local reason = tostring(msg.error or msg.message or "The provider rejected the model.")
  return with(next_state, { popup = {
    variant = "warning", title = "/model", body = "`" .. model .. "` was not accepted.\n" .. reason,
  } }), {}
end

local function reasoning_accepted(msg, state)
  return with(state, {
    provider = msg.provider or state.provider,
    reasoning_effort = msg.effort or msg.reasoning_effort or state.reasoning_effort,
  }), {}
end

-- How each tool's calls are shown. The tool says so itself. One that a config offers without
-- libs/tool can say it wrong, and is then shown by its name.
local function tools_registered(msg, state)
  local displays = {}
  for _, tool in ipairs(msg.tools) do
    displays[tool.name] = tool_display.validate(tool.display) and tool.display or nil
  end
  return with(state, { tool_displays = displays }), {}
end

local function permission_mode_changed(msg, state)
  return with(state, { gate_mode = msg.mode == "normal" and "safe" or msg.mode }), {}
end

-- === Workflows ===

-- What happens to a run and its actors (runs.lua).
local function of_run(change)
  return function(msg, state) return change(state, msg, clock.now_ms()), {} end
end

-- What an actor received, produced or called (inspector_state.lua).
local function of_actor(change)
  return function(msg, state)
    return inspector_popup.output_came(state, change(state, msg, clock.now_ms())), {}
  end
end

-- === What the terminal did by itself ===

local function selection_copied(msg, state)
  return toasts.add(state, { text = ("copied %d chars"):format(#msg.text), level = "info", ttl_ms = 4000 }),
    { common.copy(msg.text) }
end

-- It scrolls by itself and says where it is. The sidebar's place matters for its cursor, and
-- the inspector's for whether new output is in sight.
local function scrolled(msg, state)
  if msg.target_key == "sidebar" and msg.viewport_height then
    state = with(state, { sidebar_viewport = { offset = msg.scroll_y, height = msg.viewport_height } })
  elseif msg.target_key == "popup_node_inspector" and msg.scroll_y_max and inspector_popup.is_open(state) then
    state = inspector_popup.scrolled(state, msg.scroll_y >= msg.scroll_y_max)
  end
  return state, {}
end

-- === Every message ===

local on = {
  ["input.changed"] = function(msg, state) return prompt.take(msg, state), {} end,
  ["mouse.selection"] = selection_copied,
  ["mouse.wheel"] = scrolled,
  ["scroll"] = scrolled,
  [escape.timeout_kind] = escape.timeout,

  [session_protocol.session_start.kind] = opening.started,
  [opening_messages.saved_runs] = of_run(runs.saved),

  [chat_protocol.submitted.kind] = prompt_submitted,
  [chat_protocol.instruction_notice.kind] = instruction_file_read,
  [chat_protocol.error_appended.kind] = error_came,
  [chat_protocol.popup.kind] = popup_asked,
  [chat_protocol.toast.kind] = toast_asked,
  [chat_protocol.graph_result_appended.kind] = workflow_ended,
  [agentic_loop_protocol.request_completed.kind] = request_completed,

  [account_usage.values.kind] = usage_answered,
  [chat_protocol.auth_status.kind] = auth_changed,
  [chat_protocol.models_listed.kind] = models_listed,
  [chat_protocol.models_list_failed.kind] = models_list_failed,
  [session_protocol.model_selection_ack.kind] = model_accepted,
  [session_protocol.model_selection_failed.kind] = model_refused,
  [session_protocol.reasoning_selection_ack.kind] = reasoning_accepted,
  [tool_protocol.registered.kind] = tools_registered,
  [tool_protocol.mode_changed.kind] = permission_mode_changed,
  [approval_protocol.permission_requested.kind] = questions.asked,
  [approval_protocol.permission_closed.kind] = questions.closed,

  [conversation_protocol.fact_recorded.kind] = conversation.recorded,
  [conversation_protocol.rewind_rejected.kind] = conversation.rewind_rejected,
  [chat_protocol.compaction_failed.kind] = conversation.compaction_rejected,

  [graph_protocol.run_started.kind] = of_run(runs.run_started),
  [graph_protocol.nodes_declared.kind] = of_run(runs.nodes_declared),
  [graph_protocol.actor_spawned.kind] = of_run(runs.actor_spawned),
  [graph_protocol.actor_ready.kind] = of_run(runs.actor_ready),
  [graph_protocol.actor_busy.kind] = of_run(runs.actor_busy),
  [graph_protocol.actor_idle.kind] = of_run(runs.actor_idle),
  [graph_protocol.actor_killed.kind] = of_run(runs.actor_killed),
  [graph_protocol.modification_rejected.kind] = of_run(runs.modification_rejected),
  [graph_protocol.modification_noop.kind] = of_run(runs.modification_noop),
  [graph_protocol.run_complete.kind] = of_run(runs.run_complete),
  [graph_protocol.run_failed.kind] = of_run(runs.run_failed),

  [graph_protocol.arrival.kind] = of_actor(inspector_state.arrival),
  [graph_protocol.firing.kind] = of_actor(inspector_state.firing),
  [graph_protocol.diagnostic.kind] = of_actor(inspector_state.diagnostic),
  [provider_protocol.invoke_requested.kind] = of_actor(inspector_state.call_started),
  [provider_protocol.event.kind] = of_actor(inspector_state.provider_event),
  [tool_protocol.invoke.kind] = of_actor(inspector_state.call_started),
  [tool_protocol.stream.kind] = of_actor(inspector_state.tool_event),
  [tool_protocol.result.kind] = of_actor(inspector_state.tool_event),
}

-- Forget toasts and finished workflows whose time on screen is over.
local function forget_expired(state)
  local now = clock.now_ms()
  local kept_runs, shown = runs.prune(state.runs, now), {}
  for _, toast in ipairs(state.toasts) do
    if not toast_widget.is_expired(toast, now) then shown[#shown + 1] = toast end
  end
  -- This happens before every message, and nearly always there is nothing to forget.
  if kept_runs == state.runs and #shown == #state.toasts then return state end
  return with(state, { runs = kept_runs, toasts = shown })
end

local function is_from_person(kind)
  return kind:match("^key%.") or kind:match("^input%.") or kind:match("^mouse%.")
end

local function handle(msg, state, submit)
  local kind = msg.kind
  if kind:match("^key%.") then return keys.pressed(msg, state) end
  if kind == "input.submit" then return submit(msg, state) end
  -- A gate's tool calls arrive under its own name: `<gate>.tool.invoke`.
  if tool_protocol.has_addressed_kind(kind, tool_protocol.invoke) then kind = tool_protocol.invoke.kind end
  if on[kind] then return on[kind](msg, state) end
  return state, {}
end

-- `submit` handles what the person sends from the prompt (commands.lua).
function M.build(submit)
  return function(msg, state)
    state = forget_expired(state)
    -- Anything the person does between two Ctrl+C means they don't want to quit.
    if is_from_person(msg.kind) and msg.kind ~= "key.ctrl_c" then state = quit.reset(state) end

    local next_state, effects = handle(msg, state, submit)
    next_state = sidebar.follow(state, next_state, effects, msg.kind)
    return transcript.flush_graph_results_if_stable(next_state), effects
  end
end

return M
