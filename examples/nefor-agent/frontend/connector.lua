-- The connector is an ordinary child with a JSON-line stream in each direction.
local json = nefor.json
local M = {}
-- The existing native frame API checks the same LF-inclusive budget as the relay.
function M.prepare(frame, encode, admit)
  local encoded, payload = pcall(encode or json.encode, frame)
  if not encoded then return nil, "Cannot encode TUI frame: " .. tostring(payload) end
  local line = payload .. "\n"
  local called, ok, err = pcall(admit or nefor.engine.check_frame, line)
  if not called then return nil, "Cannot check TUI frame: " .. tostring(ok) end
  if not ok then return nil, err.message end
  return line
end

function M.open(command, channel, receive, failed)
  local accept_handoff
  local child = nefor.process.spawn {
    cmd = command,
    args = { channel },
    stdin_piped = true,
    on_stdout = function(line)
      local frame = json.decode(line)
      if frame.accepted then
        local accepted = accept_handoff
        accept_handoff = nil
        if accepted then accepted() end
      else
        receive(frame)
      end
    end,
    on_stderr = function(line) nefor.log.error(line) end,
    on_exit = function(code) failed("TUI connector exited (" .. tostring(code) .. ")") end,
  }
  local function send_prepared(line)
    local accepted, err = child:write_stdin(line)
    if not accepted then return nil, "Cannot send to the TUI connector: " .. tostring(err) end
    return true
  end
  local function send(frame)
    local line, err = M.prepare(frame)
    if not line then return nil, err end
    return send_prepared(line)
  end
  return {
    send = send, send_prepared = send_prepared,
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
