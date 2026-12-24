-- Use the production controller and popup rendering. The widgets are read before
-- they are drawn, so that whole strings can be compared before wrapping.
return function()
  local now = 0
  require("frontend.chat.clock").now_ms = function() return now end
  local controller = require("frontend.chat.controller").build()
  local popups = require("frontend.chat.popups")
  local state = require("frontend.chat.state").new { inspector_result_timeout_ms = 137, focus = "sidebar" }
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
