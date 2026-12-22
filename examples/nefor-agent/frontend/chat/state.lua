-- Everything the chat keeps between two messages, in one table. A handler
-- (controller.lua) returns a copy with its changes, and view.lua draws it.
--
-- This is the whole list. A field that starts as nil is there only while what it
-- stands for is, and `NIL_SENTINEL` in a change clears it.

local conversation_projection = require("frontend.chat.conversation_projection")
local raw_selector = require("frontend.chat.raw_selector")

local M = {}

-- The state before anything has happened, with these fields set differently.
function M.new(fields)
  local state = {
    -- === The session ===
    session_id = nil,
    -- Set until the session can be used, and again by /new and /resume:
    -- { operation = "new" or "resume", session_id, request_id, startup }.
    opening = nil,
    completed_resume_id = nil,   -- the opening of the saved session on screen

    -- === The transcript (entry.lua, transcript.lua) ===
    entries = {},
    in_flight = nil,             -- the place of the entry an answer streams into
    held_graph_results = nil,    -- results of workflows that wait for the turn to end
    expanded_details = false,    -- Ctrl+O: tool calls and reasoning in full
    raw_selector = raw_selector.initial(), -- numbers the tool calls for /raw
    raw_tool_id = nil,           -- the call shown raw
    tool_displays = {},          -- how each tool's calls are shown, by tool name
    instruction_notice_ids = {}, -- the instruction files already shown

    -- === The conversation ===
    conversation_id = nil,
    conversation_projection = conversation_projection.new(),
    active_turn_id = nil,
    active_turn_entry_start = nil,  -- where the turn's entries begin
    turn_discarded_assistant = nil, -- an answer of the turn was taken back
    awaiting_answer = false,     -- something was sent and nothing has come back yet
    turn_started_at = nil,       -- when it was sent, for the time beside [thinking...]
    rewind_request = nil,        -- asked to go back to an earlier prompt: { request_id, conversation_id }
    rewind_notice = nil,         -- the line under the input about it

    -- === Sent and not recorded yet (queued_input.lua) ===
    sent_entry_id = nil,         -- the entry of what was sent, by its local_id
    sent_submission_ids = nil,   -- what of it is still to be recorded
    queued_entry_id = nil,       -- the entry of what waits for the lead

    -- === The input ===
    input_value = "",
    completion = nil,            -- the open completion list
    command_completions = {},    -- where completions come from (slash.lua)
    prompt_history = {},         -- the newest first
    history_cursor = nil,        -- the place in it, while going through it

    -- === The model and its provider (model_selection.lua) ===
    provider = nil,
    model = nil,
    reasoning_effort = nil,
    pending_model_selection = nil, -- chosen, and not confirmed by the provider yet
    model_selected_by_user = nil,  -- whose choice the model is
    model_from_history = nil,
    providers = {},              -- what each provider reported, by name
    last_turn_model = nil,       -- shown when no model is known
    max_tokens = nil,            -- the size of the model's context
    max_context_tokens = nil,    -- the largest it can be set to
    current_context_tokens = nil, -- how much of it the last answer used
    usage = {},                  -- what accounts have used, by usage id
    gate_mode = "safe",          -- the permission mode

    -- === Workflows (run_panel.lua, inspector_state.lua) ===
    runs = {},                   -- by run id
    show_sidebar = true,
    focus = "prompt",            -- or "sidebar"
    sidebar_cursor = 1,
    sidebar_viewport = nil,      -- what the terminal shows of it: { offset, height }
    inspector_result_timeout_ms = nil,

    -- === Over the screen ===
    popup = nil,                 -- { variant, … } (popups.lua)
    popup_queue = {},            -- permission questions behind the one shown
    toasts = {},

    -- === Repeated keys (workflow_controls.lua, exit_controls.lua) ===
    last_esc_ms = nil,
    escape_count = nil,
    escape_token = nil,          -- names the timer that ends the wait for another Esc
    escape_token_seq = 0,
    last_ctrl_c_ms = nil,
    exit_token = nil,            -- the same for Ctrl+C
    exit_token_seq = 0,
  }
  for name, value in pairs(fields or {}) do state[name] = value end
  return state
end

return M
