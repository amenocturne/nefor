-- Runs the chat: gives it every message and every input, sends the terminal what
-- changed on screen, and does what the chat asks for (its effects).
--
--   message or input ──> chat.update ──> new state ──> chat.view ──> terminal
--                                   └──> effects ──> bus, timers, terminal
--
-- An error in the config's own code is shown over the screen, and everything goes
-- on. Only `nefor exec` ends with it (exec.lua).
local event = require("core.event")
local actor_protocol = require("nefor.actor_protocol")
local error_value = require("nefor.error")
local display = require("frontend.display")

local M = {}

function M.install(options)
  local chat = options.chat
  local state, shown = chat.initial_state, nil
  local closing, quitting, tick_pending = false, false, false
  local error_shown = false
  local connection

  local function send(frame)
    local ok, err = connection.send(frame)
    if not ok then options.failed(err) end
    return ok, err
  end

  -- One entry that can't be drawn doesn't take the screen with it. It is still an
  -- error: raised on its own, it is reported like any other (below).
  local function entry_failed(reason)
    nefor.engine.defer(function() error(reason, 0) end)
  end

  local function render()
    local root = chat.view(state, entry_failed)
    if not root then return true end
    local update = display.update(shown, root)
    if not update then return true end
    local sent, err = send(update)
    if sent then shown = root end
    return sent, err
  end

  local dispatch
  local function run(effects)
    for _, effect in ipairs(effects) do
      local kind = effect.kind
      if kind == "switch_session" then
        options.switch(effect.request)
      elseif kind == "publish" then
        options.publish(effect.body)
      elseif kind == "dispatch_after" then
        nefor.process.after(effect.delay_ms, function() dispatch(effect.body) end)
      elseif kind == "display" then
        send(effect.command)
      elseif kind == "open_link" then
        options.open_link(effect.link)
      elseif kind == "exit" then
        closing = true
        send { kind = "close" }
      end
    end
  end

  -- Draw, then run the effects. While something on screen shows a time, draw
  -- again in a second.
  dispatch = function(message, is_input)
    if closing or quitting then return true end
    local effects
    state, effects = chat.update(state, message, is_input)
    -- Asked before drawing: a run that leaves the panel in between is then
    -- already missing from this view, and no tick has to remove it.
    local ticks = chat.needs_tick and chat.needs_tick(state)
    local ok, err = render()
    run(effects)
    if not closing and not tick_pending and ticks then
      tick_pending = true
      nefor.process.after(1000, function()
        tick_pending = false
        dispatch { kind = "frontend.tick" }
      end)
    end
    return ok, err
  end

  connection = options.connect(function(frame)
    if quitting or type(frame) ~= "table" then return end
    if options.exec then return options.exec.receive(frame, dispatch) end
    if frame.frontend_quit == true then
      quitting = true
      options.quit()
    elseif not closing and type(frame.input) == "table" then
      local kind = frame.input.kind
      if error_shown and (kind == "input.submit" or kind:match("^key%.")) then
        error_shown = false
        send { kind = "frontend_error" }
      end
      dispatch(frame.input, true)
    end
  end)

  if options.exec then
    options.exec.bind(send, options.publish, function() return shown end, function()
      closing = true
      options.quit()
    end)
  end

  -- A Lua callback raised, in this frontend or anywhere else in the config.
  -- The terminal draws the line over whatever is on screen, so it shows even
  -- when the chat's own update or view is what broke. The first error usually
  -- causes the next ones, so it stays until the person presses a key or sends
  -- a message; typing leaves it. The engine log has every one in full.
  nefor.bus.on_event(actor_protocol.handler_failed.kind, function(entry)
    local message = "Lua error: " .. error_value.without_traceback(event.decode(entry).body.message)
    if options.exec then return options.exec.crashed("lua_error", message) end
    if closing or quitting or error_shown then return end
    error_shown = true
    send { kind = "frontend_error", message = message }
  end)

  render()
  return {
    -- Show the chat a message. Says whether the terminal got the new screen, and why not.
    show = function(message)
      if closing or quitting then return true end
      local ok, err = dispatch(message)
      if options.exec then options.exec.observe(message) end
      return ok, err
    end,
    stop = function() closing = true end,
  }
end

return M
