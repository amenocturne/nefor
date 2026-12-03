-- The config chooses what the screen sees and what an ordinary input means.
-- The transport is a private connector; rendering and widget state stay in the TUI.
local event = require("core.event")

local M = {}

function M.install(options)
  local quitting = false
  local connection = options.connect(function(frame)
    if quitting or type(frame) ~= "table" then return end
    if frame.frontend_quit == true then
      quitting = true
      options.quit()
    elseif frame.next_session then
      options.switch(frame.next_session)
    elseif type(frame.input) == "table" then
      local translate = options.inputs[frame.input.kind]
      local body = translate and translate(frame.input)
      if body then options.publish(body) end
    end
  end)

  local function send_private(frame)
    if quitting then return nil, "TUI has quit" end
    return connection.send(frame)
  end

  options.fold(function(entry, projected)
    if quitting or entry.historical then return end
    local message = event.decode(entry)
    if not message then return end
    local project = options.display[message.kind]
    local body = projected or (project and project(message.body, entry))
    if body then
      local sent, err = send_private({ type = "event", from = message.decoded.from, ts = message.decoded.ts, body = body })
      if not sent then options.failed(err) end
    end
  end, send_private, function(wire)
    if quitting then return nil, "TUI has quit" end
    return connection.send_prepared(wire)
  end)
end

return M
