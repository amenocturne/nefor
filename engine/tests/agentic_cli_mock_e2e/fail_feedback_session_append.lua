-- Copied example agent only. Fail one concrete raw append after the real manager
-- published it. Do not change the manager result or native MAG egress.
local original_open = io.open
local failed = false
io.open = function(path, mode)
  local fh, err, code = original_open(path, mode)
  if not fh or mode ~= "a" or not path:match("/sessions/[^/]+%.jsonl$") then return fh, err, code end
  return {
    write = function(_, content)
      if not failed then
        local row = nefor.json.decode(content)
        local env = row.payload and nefor.json.decode(row.payload)
        local body = env and env.body
        local event = body and body.event
        if env and env.from == "conversation-manager" and body.kind == "conversation.fact.recorded"
            and body.duplicate == false and event.kind == "tool_result_recorded" and event.allocation == "continuation" then
          failed = true
          local f = assert(original_open("writer-append-actually-failed.json", "wb"))
          assert(f:write(nefor.json.encode({event_id = event.event_id, sequence = event.sequence,
            run_id = event.run_id, session_id = body.session_id, path = path}))); assert(f:close())
          return nil, "fixture denied exact raw settlement append"
        end
      end
      return fh:write(content)
    end,
    flush = function() return fh:flush() end,
    close = function() return fh:close() end,
  }
end
