return function(phase, value)
  if phase ~= "actor-start" then return value end
  local function trace(event)
    local f = assert(io.open("plugin-loss-trace.jsonl", "a"))
    assert(f:write(nefor.json.encode(event), "\n"))
    assert(f:close())
  end
  local consume = on_process_observation
  on_process_observation = function(observation)
    trace(observation)
    consume(observation)
  end
  for _, kind in ipairs { "ncp.delivery_failed", "agentic_loop.request_completed" } do
    nefor.bus.on_event(kind, function(entry)
      if not entry.historical then trace(nefor.json.decode(entry.payload).body) end
    end)
  end
  return value
end
