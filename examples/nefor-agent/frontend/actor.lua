-- Reduce local projections and terminal input into the chat model, then run
-- its effects in order. Only display data and commands go to the terminal.
local event = require("core.event")
local display = require("frontend.display")

local M = {}

function M.install(options)
  local spec = options.model
  local model, shown = spec.initial_state, nil
  local closing, quitting, tick_pending = false, false, false
  local connection
  local diagnostic

  local function send(frame)
    local ok, err = connection.send(frame)
    if not ok then options.failed(err) end
    return ok, err
  end

  local function report_error(phase, err)
    diagnostic = phase
    send { kind = "frontend_error", message = phase .. ": " .. tostring(err) }
  end

  local function render()
    local ok, err = pcall(function()
      local root = spec.view(model)
      if not root then return true end
      local update = display.update(shown, root)
      if update then
        local sent, message = send(update)
        if not sent then return nil, message end
        shown = root
      end
      return true
    end)
    if not ok then report_error("view", err) end
    return ok and err
  end

  local function reduce(message, is_input)
    local ok, next_model, effects = pcall(spec.update, model, message, is_input)
    if not ok then
      report_error("update", next_model)
      return nil
    end
    model = next_model
    return effects
  end

  local dispatch
  local function run(effects)
    for _, effect in ipairs(effects) do
      local kind = effect.kind
      if kind == "emit" and effect.body.next_session then
        options.switch(effect.body.next_session)
      elseif kind == "emit" or kind == "send_to" then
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
      else
        error("Unknown frontend effect: " .. tostring(kind))
      end
    end
  end

  local function finish(effects, is_input)
    -- Asked before drawing: a run that leaves the panel in between is then
    -- already missing from this view, and no tick has to remove it.
    local ticks = spec.needs_tick and spec.needs_tick(model)
    local ok = render()
    if ok and diagnostic and (is_input or diagnostic == "view") then
      diagnostic = nil
      send { kind = "frontend_error" }
    end
    run(effects)
    if not closing and not tick_pending and ticks then
      tick_pending = true
      nefor.process.after(1000, function()
        tick_pending = false
        dispatch { kind = "frontend.tick" }
      end)
    end
    return ok
  end

  dispatch = function(message, is_input)
    if closing or quitting then return true end
    local effects = reduce(message, is_input)
    if effects then return finish(effects, is_input) end
  end

  connection = options.connect(function(frame)
    if quitting or type(frame) ~= "table" then return end
    if options.exec then return options.exec.receive(frame, dispatch) end
    if frame.frontend_quit == true then
      quitting = true
      options.quit()
    elseif not closing and type(frame.input) == "table" then
      dispatch(frame.input, true)
    end
  end)

  if options.exec then
    options.exec.bind(send, options.publish, function() return shown end, function()
      closing = true
      options.quit()
    end)
  end

  local function projected(envelope)
    local message = {}
    for key, value in pairs(envelope.body) do message[key] = value end
    message._event_source = envelope.from
    return message
  end

  local function batch(envelopes)
    if closing or quitting then return nil, "TUI has quit" end
    local effects = {}
    for _, envelope in ipairs(envelopes) do
      local step = reduce(projected(envelope))
      for _, effect in ipairs(step or {}) do effects[#effects + 1] = effect end
    end
    return finish(effects)
  end

  options.fold(function(entry, projection)
    if closing or quitting or entry.historical then return end
    local message = event.decode(entry)
    if not message then return end
    local project = options.display[message.kind]
    local body = projection or (project and project(message.body, entry))
    if body then
      dispatch(projected { from = message.decoded.from, body = body })
      if options.exec then options.exec.observe(body) end
    end
  end, function(envelope) return dispatch(projected(envelope)) end, batch)
  render()
  return function() closing = true end
end

return M
