-- Everything the chat keeps between two messages, in one table. A handler
-- (controller.lua) returns a copy with its changes, and view.lua draws it.
--
-- This is the whole list. A field that starts as nil is there only while what it
-- stands for is, and `NONE` in a change clears it.

local new_histories = require("libs.conversation-history").new
local new_entries = require("frontend.chat.entry_list").new

local M = {}

-- The state before anything has happened, with these fields set differently.
function M.new(fields)
  local state = {
    -- === The session ===
    session_id = nil,
    -- Set until the session can be used, and again by /new and /resume:
    -- { operation = "new" or "resume", session_id, request_id, startup }.
    opening = nil,
    waiting_for = nil,           -- the programs that take long to start, as one text
    refused = nil,               -- it could not be opened; another one can
    broken = nil,                -- it was opened, but could not be shown: only quitting is left

    -- === The transcript (entry.lua, transcript.lua) ===
    entries = new_entries(),     -- a list that is changed in place (entry_list.lua)
    held_graph_results = {},     -- results of workflows that the model hasn't read yet
    expanded_details = false,    -- Ctrl+O: tool calls and reasoning in full
    raw_tool_id = nil,           -- the call shown raw
    tool_displays = {},          -- how each tool's calls are shown, by tool name

    -- === The conversation ===
    conversation_id = nil,       -- the lead's, once it has one
    histories = new_histories(), -- the chat's own copy of it, which is changed in place
    active_turn_id = nil,        -- the turn of the lead that runs, …
    turn_started_at = nil,       -- … and since when
    request = nil,               -- what its model is asked now: { id, usage }
    open_workflows = {},         -- while a saved session is read: those that it has no end of yet
    failure_passes = nil,        -- its last request failed, and can go well when asked again
    awaiting_answer = false,     -- something was sent and nothing has come back yet
    waiting_since = nil,         -- when it was sent, for the time beside [thinking...]
    rewind_notice = nil,         -- the line under the input after going back to an earlier prompt

    -- === The input ===
    input_value = "",
    completion = nil,            -- the open completion list
    completion_sources = {},     -- what can be completed (slash.lua)
    prompt_history = {},         -- the newest first
    history_cursor = nil,        -- the place in it, while going through it
    last_typed_ms = nil,         -- when a key was last pressed, except to answer a question

    -- === The model and its provider (model_selection.lua) ===
    provider = nil,
    model = nil,
    reasoning_effort = nil,
    model_from_history = nil,    -- whether a saved session has said which one it is
    pending = {},                -- what the next turn will have: { provider, model, effort } that
                                 -- were chosen, and `compaction` once /compact was asked for
    providers = {},              -- what each provider reported, by name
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

    -- === Over the screen ===
    popup = nil,                 -- { variant, … } (popups.lua)
    popup_queue = {},            -- permission questions behind the one shown, or waiting for a pause
    popups_behind = {},          -- other popups that opened behind a question
    toasts = {},

    -- === Repeated keys (escape.lua, quit.lua) ===
    escapes = nil,               -- Esc was just pressed: { count, last_ms }
    last_ctrl_c_ms = nil,
  }
  for name, value in pairs(fields or {}) do state[name] = value end
  return state
end

return M
