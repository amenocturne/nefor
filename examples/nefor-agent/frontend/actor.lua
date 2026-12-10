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

  local function send(frame)
    local ok, err = connection.send(frame)
    if not ok then options.failed(err) end
    return ok, err
  end

  local function render()
    local root = spec.view(model)
    local update = display.update(shown, root)
    if update then
      local ok, err = send(update)
      if not ok then return nil, err end
      shown = root
    end
    return true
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

  local function finish(effects)
    local ok, err = render()
    run(effects)
    if not closing and not tick_pending and spec.needs_tick and spec.needs_tick(model) then
      tick_pending = true
      nefor.process.after(1000, function()
        tick_pending = false
        dispatch { kind = "frontend.tick" }
      end)
    end
    return ok, err
  end

  dispatch = function(message, is_input)
    if closing or quitting then return true end
    local effects
    model, effects = spec.update(model, message, is_input)
    return finish(effects)
  end

  connection = options.connect(function(frame)
    if quitting or type(frame) ~= "table" then return end
    if frame.frontend_quit == true then
      quitting = true
      options.quit()
    elseif not closing and type(frame.input) == "table" then
      dispatch(frame.input, true)
    end
  end)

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
      local step
      model, step = spec.update(model, projected(envelope))
      for _, effect in ipairs(step) do effects[#effects + 1] = effect end
    end
    return finish(effects)
  end

  options.fold(function(entry, projection)
    if closing or quitting or entry.historical then return end
    local message = event.decode(entry)
    if not message then return end
    local project = options.display[message.kind]
    local body = projection or (project and project(message.body, entry))
    if body then dispatch(projected { from = message.decoded.from, body = body }) end
  end, function(envelope) return dispatch(projected(envelope)) end, batch)
  render()
  if spec.ready then options.publish(spec.ready) end
  return function() closing = true end
end

return M
