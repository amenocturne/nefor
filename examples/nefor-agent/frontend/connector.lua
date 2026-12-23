-- The connection to the terminal: a Unix socket with one JSON message per line
-- each way. What is sent there is listed in plugins/nefor-tui/README.md.
local json = nefor.json
local M = {}
-- `lost` hears the channel close: the nefor program or the terminal is gone.
function M.open(channel, receive, failed, lost)
  local accept_handoff
  local enqueue = nefor.process.connect_unix_lines(channel, function(line)
    local frame = assert(json.decode(line))
    if frame.accepted then
      local accepted = accept_handoff
      accept_handoff = nil
      if accepted then accepted() end
    else
      receive(frame)
    end
  end, function(reason) (lost or failed)("TUI connection closed: " .. reason) end)
  local function send(frame)
    local payload, err = json.encode(frame)
    if not payload then return nil, "Cannot encode TUI frame: " .. err end
    local accepted, failure = enqueue(payload .. "\n")
    if not accepted then return nil, "Cannot send to the TUI connector: " .. tostring(failure) end
    return true
  end
  return {
    send = send,
    handoff = function(request, accepted)
      accept_handoff = accepted
      local sent, err = send({ next_session = request })
      if not sent then
        accept_handoff = nil
        failed(err)
      end
    end,
  }
end

return M
