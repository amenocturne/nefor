-- The chat as actor.lua runs it: turns what the terminal sends into messages for
-- chat/init.lua, and the chat's `tui` calls into commands for the terminal.
local chat = require("frontend.chat.init")
local run_panel = require("frontend.chat.run_panel")
local primitives = require("libs.tui.primitives")

local M = {}

local function now_ms()
  local y, m, d, h, min, s, ms = nefor.engine.now():match("^(%d+)-(%d+)-(%d+)T(%d+):(%d+):(%d+)%.(%d%d%d)")
  return os.time { year = y, month = m, day = d, hour = h, min = min, sec = s, isdst = false } * 1000 + tonumber(ms)
end

-- The chat calls the global `tui`: to build widgets, read the clock and scroll.
-- It is there only while the chat runs.
local function with_bindings(api, fn, ...)
  local previous = rawget(_G, "tui")
  rawset(_G, "tui", api)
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

function M.new(cfg, opening, saved_sessions)
  local queued
  local function display(command) queued[#queued + 1] = { kind = "display", command = command } end
  local api = setmetatable({
    now_ms = now_ms,
    scroll_to = function(key, offset) display { kind = "scroll_to", key = key, y = offset } end,
    scroll_by = function(key, delta) display { kind = "scroll_by", key = key, delta = delta } end,
    scroll_into_view = function(key) display { kind = "scroll_into_view", key = key } end,
    scroll_reveal = function(key, start, finish)
      display { kind = "scroll_reveal", key = key, start = start, finish = finish }
    end,
    copy_to_clipboard = function(text) display { kind = "copy", text = text } end,
  }, { __index = primitives })
  local spec = with_bindings(api, chat.new, cfg, opening, saved_sessions)
  return {
    initial_state = spec.initial_state,
    on_open = spec.on_open,
    view = function(state) return primitives.encode(with_bindings(api, spec.view, state)) end,
    -- Whether something on screen changes with the clock alone.
    needs_tick = function(state)
      return state.pending or state.active_turn_id ~= nil or state.popup ~= nil
        or run_panel.any_active(state.runs, now_ms()) or #(state.toasts or {}) ~= 0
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
      queued = {}
      local next_state, effects = with_bindings(api, spec.update, state, message)
      if not next_state.opening then
        local before, after = state.input_value or "", next_state.input_value or ""
        -- The terminal edits the input by itself. When the chat changes it, say
        -- what it should still hold, so that a key typed since isn't lost.
        local expected = before
        if message.kind == "input.changed" then
          expected = message.value
        elseif message.kind == "input.submit" then
          expected = ""
        end
        if expected ~= after then
          display { kind = "set_value", key = "input", value = after, expected = expected }
        end
      end
      for _, effect in ipairs(effects) do queued[#queued + 1] = effect end
      if link then queued[#queued + 1] = { kind = "open_link", link = link } end
      return next_state, queued
    end,
  }
end

return M
