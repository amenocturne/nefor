-- The input line, with its completion list and the earlier prompts. The terminal edits
-- the text itself; the rest is the prompt widget's (libs/tui/widget).
local widget = require("libs.tui.widget.prompt")
local common = require("frontend.chat.common")
local with = common.with
local NONE = common.NONE

local M = {}

-- Offer a message to the prompt: typing, and the keys of its completion list and of the
-- earlier prompts. Returns nothing when it isn't for the prompt.
function M.take(msg, state)
  local changed = widget.handle({
    state = { value = state.input_value, completion = state.completion, history_cursor = state.history_cursor },
    sources = state.completion_sources,
    context = state,
    history = state.prompt_history,
  }, msg)
  return changed and with(state, {
    input_value = changed.value,
    completion = changed.completion or NONE,
    history_cursor = changed.history_cursor or NONE,
  })
end

-- The tool calls that `/raw` completes to have changed.
function M.refresh_completion(state)
  if not state.completion then return state end
  local list = widget.complete(state.input_value, state.completion_sources, state)
  return with(state, { completion = list or NONE })
end

return M
