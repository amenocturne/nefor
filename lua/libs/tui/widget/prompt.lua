-- An input with a list of completions above it, and the earlier prompts under the up arrow.
-- The terminal edits the text; this says what the list offers and what the keys do.
--
-- The caller keeps its state, and gets a new one after a message that was for the prompt:
--
--   value           what is typed
--   completion      the open list: { source, typed, matches, cursor }
--   history_cursor  the place in `history`, while the arrows go through it
--
-- What can be completed is a list of sources:
--
--   trigger  the character that starts it
--   anchor   where: "start" is at the start of the text, with any words after it;
--            "word" is at the start of its last word
--   matches  fn(typed, context): what there is for the text after the trigger
--   line     fn(match): how the list shows one
--   apply    fn(match, value, typed): the text after one is taken
local tui = require("libs.tui.primitives")
local box = require("libs.tui.box")
local picker = require("libs.tui.widget.picker")

local M = {}

local LIST_HEIGHT = 8

-- === Completion ===

-- What was typed for this source, without the trigger. Nothing when it isn't for it.
local function typed_for(source, text)
  if source.anchor == "word" then
    local word = text:match("^.*%s(%S*)$") or text
    -- `me@home` and `@me@home` are no use of the trigger.
    return word:match("^%" .. source.trigger .. "([^%" .. source.trigger .. "]*)$")
  end
  return text:sub(1, 1) == source.trigger and text:sub(2) or nil
end

-- The list for this text, or nothing when it completes nothing.
function M.complete(text, sources, context)
  for _, source in ipairs(sources) do
    local typed = typed_for(source, text)
    if typed then
      return { source = source, typed = typed, matches = source.matches(typed, context), cursor = 1 }
    end
  end
end

-- The text with the match under the cursor in it. Nothing when nothing matches.
local function text_with_match(state)
  local list = state.completion
  local match = list.matches[list.cursor]
  return match and list.source.apply(match, state.value, list.typed)
end

local function list_key(kind, state, sources, context)
  local list = state.completion
  local cursor = picker.moved(kind, list.cursor, #list.matches)
  if cursor then
    local moved = { source = list.source, typed = list.typed, matches = list.matches, cursor = cursor }
    return { value = state.value, completion = moved, history_cursor = state.history_cursor }
  elseif kind == "key.tab" then
    local text = text_with_match(state)
    if not text then return state end
    return { value = text, completion = M.complete(text, sources, context), history_cursor = state.history_cursor }
  end
end

-- === Earlier prompts ===

-- The up arrow begins with an empty input only: elsewhere it is for the text or the
-- transcript. `history` has the newest first.
local function history_key(kind, state, history)
  local place = state.history_cursor
  if kind == "key.up" and #history > 0 and (place or state.value == "") then
    local older = math.min((place or 0) + 1, #history)
    return { value = history[older], history_cursor = older }
  elseif kind == "key.down" and place then
    if place == 1 then return { value = "" } end
    return { value = history[place - 1], history_cursor = place - 1 }
  end
end

-- === Messages and drawing ===

-- `prompt` has `state`, `sources`, the `context` they are given and `history`. Returns the
-- next state, or nothing when the message is not for the prompt.
function M.handle(prompt, msg)
  local state = prompt.state
  if msg.kind == "input.changed" then
    local list = M.complete(msg.value, prompt.sources, prompt.context)
    local before = state.completion
    -- The same text again keeps the place in the list.
    if list and before and before.source == list.source and before.typed == list.typed then list = before end
    return { value = msg.value, completion = list }
  end
  if state.completion then return list_key(msg.kind, state, prompt.sources, prompt.context) end
  return history_key(msg.kind, state, prompt.history)
end

local function completion_list(list, cursor_style, empty_style)
  return picker.view {
    rows = list.matches,
    cursor = list.cursor,
    height = LIST_HEIGHT,
    line = list.source.line,
    cursor_style = cursor_style,
    empty = tui.text { content = "no matches", style = empty_style, wrap = "none" },
  }
end

-- `prompt` has:
--   key, focused, placeholder    of the input
--   pasted_images                the folder where an image goes that is pasted into it;
--                                without one, none can be pasted
--   style                        of its border
--   completion                   the open list, if there is one
--   cursor_style, empty_style    of the list
function M.view(prompt)
  local input = tui.text_input {
    key = prompt.key,
    focused = prompt.focused,
    placeholder = prompt.placeholder,
    pasted_images = prompt.pasted_images,
    max_lines = 6,
  }
  -- With its key the input stays the same one when the list opens above it.
  local field = box.around(input, prompt.style, "input-field")
  local list = prompt.completion and completion_list(prompt.completion, prompt.cursor_style, prompt.empty_style)
  return tui.column { key = "input-field", children = list and { list, field } or { field } }
end

return M
