-- The chat as actor.lua runs it: turns what the terminal sends into messages for
-- chat/init.lua, and tells the terminal when the chat changed the input.
local run_panel = require("frontend.chat.run_panel")
local primitives = require("libs.tui.primitives")

local M = {}

local function now_ms()
  local y, m, d, h, min, s, ms = nefor.engine.now():match("^(%d+)-(%d+)-(%d+)T(%d+):(%d+):(%d+)%.(%d%d%d)")
  return os.time { year = y, month = m, day = d, hour = h, min = min, sec = s, isdst = false } * 1000 + tonumber(ms)
end

-- The chat calls the global `tui` to build widgets and to read the clock. It is
-- there only while the chat runs.
local TUI = setmetatable({ now_ms = now_ms }, { __index = primitives })

local function with_tui(fn, ...)
  local previous = rawget(_G, "tui")
  rawset(_G, "tui", TUI)
  local a, b = fn(...)
  rawset(_G, "tui", previous)
  return a, b
end

-- The message for an input, or nothing for one the chat has no use for.
local function translate(input)
  local kind = input.kind
  if kind == "input.change" or kind == "input.submit" then
    if type(input.value) ~= "string" then return end
    return { kind = kind == "input.change" and "input.changed" or kind,
      value = input.value, target_key = input.target_key }
  elseif kind == "mouse.release" and type(input.selected_text) == "string" and input.selected_text ~= "" then
    return { kind = "mouse.selection", text = input.selected_text }
  elseif kind == "mouse.click" or kind == "mouse.release" or kind == "mouse.wheel"
      or kind == "scroll" or kind:match("^key%.") then
    return input
  end
end

-- The terminal edits the input by itself. When the chat changes it, say what it
-- should still hold, so that a key typed since isn't lost.
local function input_correction(before, after, message)
  if after.opening then return nil end
  local expected = before.input_value
  if message.kind == "input.changed" then expected = message.value
  elseif message.kind == "input.submit" then expected = "" end
  if expected == after.input_value then return nil end
  return { kind = "display", command = {
    kind = "set_value", key = "input", value = after.input_value, expected = expected,
  } }
end

function M.new(settings, opening, given)
  local chat = with_tui(require("frontend.chat.init").new, settings, opening, given)
  return {
    initial_state = chat.initial_state,
    on_open = chat.on_open,
    view = function(state, failed, is_opening) return primitives.encode((with_tui(chat.view, state, failed, is_opening))) end,
    -- Whether something on screen changes with the clock alone.
    needs_tick = function(state)
      return state.awaiting_answer or state.active_turn_id ~= nil or state.popup ~= nil
        or run_panel.any_active(state.runs, now_ms()) or #state.toasts ~= 0
    end,
    update = function(state, message, is_input)
      local link
      if is_input then
        local kind = message.kind
        if type(kind) ~= "string" then return state, {} end
        if kind == "mouse.release" and not (message.selected_text and message.selected_text ~= "")
            and type(message.link) == "string" and not state.opening then
          link = message.link
        end
        message = translate(message)
        if not message then return state, {} end
      end
      local next_state, effects = with_tui(chat.update, state, message)
      -- What the chat wants done on the screen comes first, then the input.
      local queued = {}
      for _, effect in ipairs(effects) do
        if effect.kind == "display" then queued[#queued + 1] = effect end
      end
      queued[#queued + 1] = input_correction(state, next_state, message)
      for _, effect in ipairs(effects) do
        if effect.kind ~= "display" then queued[#queued + 1] = effect end
      end
      if link then queued[#queued + 1] = { kind = "open_link", link = link } end
      return next_state, queued
    end,
  }
end

return M
