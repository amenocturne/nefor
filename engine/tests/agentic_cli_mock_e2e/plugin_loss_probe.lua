return function(phase, value)
  if phase ~= "session-opening" then return value end
  local function trace(event)
    local f = assert(io.open("plugin-loss-trace.jsonl", "a"))
    assert(f:write(nefor.json.encode(event), "\n"))
    assert(f:close())
  end
  for _, spec in ipairs(value.actors) do
    if spec.command then
      spec.watch_exit = function(code, exit)
        trace { kind = "exit", peer = spec.name, code = code }
        exit(code)
      end
    end
  end
  nefor.bus.on_event("agentic_loop.request_completed", function(entry)
    if not entry.historical then trace(nefor.json.decode(entry.payload).body) end
  end)
  return value
end
