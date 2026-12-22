-- The input line, with its completion list and the history of prompts. The
-- terminal edits the text itself; the rest is the prompt widget's
-- (libs/tui/widget).

local prompt = require("libs.tui").widget.prompt
local common = require("frontend.chat.common")
local shallow_merge = common.shallow_merge

local M = {}

-- The widget keeps its state in `value`, `completion` and
-- `history_cursor`; the screen's state holds them next to everything else.
local function options(state)
  return {
    state = { value = state.input_value, completion = state.completion, history_cursor = state.history_cursor },
    on_change = "input.changed",
    on_submit = "input.submit",
    completions = state.command_completions,
    completion_context = state,
    history = function() return state.prompt_history end,
  }
end

local function changed(state, patch)
  return shallow_merge(state, {
    input_value = patch.value, completion = patch.completion, history_cursor = patch.history_cursor,
  })
end

-- Offer a message to the prompt: typing, and the keys of its completion list
-- and of its history. Returns nothing when it isn't for the prompt.
function M.take(msg, state)
  local result = prompt.handle(options(state), msg)
  return result and changed(state, result.state)
end

-- The tool calls `/raw` completes to have changed.
function M.refresh_completion(state)
  if state.completion == nil then return state end
  return changed(state, prompt.refresh_completion(options(state), { value = state.input_value }))
end

return M
