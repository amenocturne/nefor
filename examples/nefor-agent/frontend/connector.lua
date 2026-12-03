-- The connector is an ordinary child with a JSON-line stream in each direction.
local json = nefor.json
local M = {}
local MAX_FRAME_BYTES = 16 * 1024 * 1024 -- includes LF, like the wrapper relay

function M.open(command, channel, receive, failed, max_frame_bytes)
  local accept_handoff
  local limit = max_frame_bytes or MAX_FRAME_BYTES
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
  local function send(frame)
    local encoded, line = pcall(json.encode, frame)
    if not encoded then return nil, "Cannot encode TUI frame: " .. tostring(line) end
    local bytes = #line + 1
    if bytes > limit then
      return nil, ("TUI frame exceeds transport limit (%d bytes, limit %d including LF)"):format(bytes, limit)
    end
    local accepted, err = child:write_stdin(line .. "\n")
    if not accepted then return nil, "Cannot send to the TUI connector: " .. tostring(err) end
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
