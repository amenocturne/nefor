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

-- While the input has the focus the terminal keeps what is typed to it. A popup and the
-- sidebar need those keys, so they take the focus away.
function M.has_focus(state)
  local popup_needs_keys = state.popup and state.popup.variant ~= "help"
  return state.opening == nil and not popup_needs_keys and state.focus == "prompt"
end

-- A letter that was typed right after the input got the focus: the terminal didn't know that
-- yet, and sent the key. Returns nothing for any other key.
function M.type_late(key, state)
  local letter = key == "key.space" and " " or key:match("^key%.(.+)$")
  if utf8.len(letter) ~= 1 or not M.has_focus(state) then return nil end
  return M.take({ kind = "input.changed", value = state.input_value .. letter }, state)
end

-- The tool calls that `/raw` completes to have changed.
function M.refresh_completion(state)
  if not state.completion then return state end
  local list = widget.complete(state.input_value, state.completion_sources, state)
  return with(state, { completion = list or NONE })
end

return M
