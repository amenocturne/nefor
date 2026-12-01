local trace = assert(io.open("overflow.jsonl", "w"))
local function record(body)
  trace:write(nefor.json.encode(body), "\n")
  trace:flush()
end

local deliver = nefor.engine.deliver
local triggered = false
nefor.engine.deliver = function(peer, payload)
  if peer == "mag" and not triggered then
    local env = nefor.json.decode(payload)
    if env.body.kind == "conversation.provider.event" and env.body.text == "Required delta at overflow" then
      triggered = true
      record { kind = "fixture.required_delivery", request_id = env.body.request_id }
      -- Suspend only this test's MAG child. The first frame exceeds the pipe
      -- buffer, so even if the writer starts early it cannot drain the burst.
      local pid_file = assert(io.popen('pgrep -P "$PPID" -x mag-plugin'))
      local pid = assert(tonumber(pid_file:read("*l")))
      assert(pid_file:close())
      assert(os.execute("kill -STOP " .. pid))
      local ok, err = pcall(function()
        local padding = nefor.json.encode({ type = "event", from = "overflow-fixture", ts = env.ts,
          body = { kind = "fixture.padding", text = string.rep("x", 1024 * 1024) } })
        deliver(peer, padding)
        local filler = nefor.json.encode({ type = "event", from = "overflow-fixture", ts = env.ts,
          body = { kind = "fixture.padding" } })
        for _ = 1, 1024 do deliver(peer, filler) end
        deliver(peer, payload)
      end)
      assert(os.execute("kill -CONT " .. pid))
      if not ok then error(err) end
      return
    end
  end
  return deliver(peer, payload)
end

function observe_dispatch()
  local starter_dispatch = dispatch
  local seen = 0
  dispatch = function(log)
    for i = seen + 1, #log do
      local entry = log[i]
      local env = nefor.json.decode(entry.payload)
      local body = env.body
      if (entry.origin == "engine" and body.plugin == "mag")
          or body.kind == "agentic_loop.request_completed" or body.kind == "mag.run_result"
          or body.kind == "chat.input.submit" then
        record(body)
      end
      if body.kind == "chat.input.submit" and body.text == "Release mock provider" then
        assert(io.open("release-provider", "w")):close()
      end
    end
    seen = #log
    starter_dispatch(log)
  end
end
