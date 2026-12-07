-- Observe the actual delivery call to MAG, before its parser can ignore
-- anything. The wrapper's TUI is reached over a private channel, not as an
-- NCP peer, so what the other actors can see is taken from the bus.
local trace = assert(io.open("provider-pressure.jsonl", "w"))
local deliver = nefor.engine.deliver
nefor.engine.deliver = function(peer, payload)
  if peer == "mag" then
    local env = nefor.json.decode(payload)
    if env.body.kind:match("^conversation%.provider%.")
        or env.body.kind == "mag.run_started" or env.body.kind == "mag.run_result" then
      trace:write(nefor.json.encode({ peer = peer, body = env.body }), "\n")
      trace:flush()
    end
  end
  return deliver(peer, payload)
end

local send = nefor.engine.send
local queued = 0
nefor.engine.send = function(payload, ...)
  local result = table.pack(send(payload, ...))
  local env = nefor.json.decode(payload)
  if env.body.kind == "conversation.provider.event.reported"
      or env.body.kind == "mag.run_started" or env.body.kind == "mag.run_result" then
    trace:write(nefor.json.encode({ peer = "bus", body = env.body }), "\n")
    trace:flush()
  end
  if env.body.kind == "agentic_loop.request_completed" then
    trace:write(nefor.json.encode({ peer = "engine", body = env.body }), "\n")
    trace:flush()
  end
  if env.from == "nefor-tui" and env.body.kind == "chat.input.submit" then
    trace:write(nefor.json.encode({ peer = "engine", body = env.body }), "\n")
    trace:flush()
    queued = queued + 1
    if queued == 4 then assert(io.open("release-provider", "w")):close() end
  end
  return table.unpack(result, 1, result.n)
end
