-- Use the production controller and popup rendering, with a widget recorder
-- at the TUI host boundary so whole strings can be compared before wrapping.
return function()
  local sentinel = {}
  package.preload["libs.tui"] = function()
    return { util = { NIL = sentinel, shallow_merge = function(a, b)
      local merged = {}
      for k, v in pairs(a or {}) do merged[k] = v end
      for k, v in pairs(b or {}) do if v == sentinel then merged[k] = nil else merged[k] = v end end
      return merged
    end }, widget = { popup = { view = function(spec) return spec end } } }
  end
  local identity = function(spec) return spec end
  local now = 0
  tui = { now_ms = function() return now end, text = identity, column = identity,
    scroll_to = function() end, scroll_reveal = function() end }
  local controller = require("frontend.chat.controller").build()
  local popups = require("frontend.chat.popups")
  local state = { inspector_result_timeout_ms = 137, runs = {}, entries = {}, focus = "sidebar",
    conversation_projection = require("frontend.chat.conversation_projection").new() }
  local function dispatch(kind, msg)
    msg = msg or {}; msg.kind = kind
    local effects
    state, effects = controller(msg, state)
    return effects
  end
  local function text_present(needle, exact)
    local function find(widget)
      if type(widget) ~= "table" then return false end
      if type(widget.content) == "string" then
        if exact and widget.content == needle or not exact and widget.content:find(needle, 1, true) then return true end
      end
      for _, child in pairs(widget) do if find(child) then return true end end
      return false
    end
    return find(popups.view(state))
  end
  return dispatch, text_present, function() return state end, function(ms) now = ms end
end
