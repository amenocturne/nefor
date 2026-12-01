local trace = assert(io.open("overflow.jsonl", "w"))
local function record(body)
  trace:write(nefor.json.encode(body), "\n")
  trace:flush()
end

local function fill_mag_queue(ts)
  local function frame(text)
    return nefor.json.encode({ type = "event", from = "overflow-fixture", ts = ts,
      body = { kind = "fixture.padding", text = text } })
  end
  local padding = frame(string.rep("x", 1024 * 1024))
  local filler = frame()
  -- If the writer pops the first frame, the stopped child cannot drain a
  -- pipe-sized write until the whole burst is queued. If it hasn't popped
  -- it, that frame counts toward the cap too. Neither order requires a
  -- particular frame to trip the cap.
  local pid_file = assert(io.popen('pgrep -P "$PPID" -x mag-plugin'))
  local pid = assert(tonumber(pid_file:read("*l")))
  assert(pid_file:close())
  assert(os.execute("kill -STOP " .. pid))
  local ok, err = pcall(function()
    nefor.engine.deliver("mag", padding)
    for _ = 1, 1025 do nefor.engine.deliver("mag", filler) end
  end)
  assert(os.execute("kill -CONT " .. pid))
  -- The writer may close before the burst ends. Only the Engine's separate
  -- transport failure event can establish that the queue actually overflowed.
  if not ok and nefor.engine.error_kind(err) ~= "writer_closed" then error(err, 0) end
  return not ok
end

function observe_dispatch()
  local starter_dispatch = dispatch
  local seen = 0
  local triggered = false
  dispatch = function(log)
    local exited = false
    for i = seen + 1, #log do
      local entry = log[i]
      local env = nefor.json.decode(entry.payload)
      local body = env.body
      if (entry.origin == "engine" and body.plugin == "mag")
          or body.kind == "agentic_loop.request_completed" or body.kind == "mag.run_result"
          or body.kind == "chat.input.submit" then
        record(body)
      end
      if triggered and entry.origin == "engine" and body.plugin == "mag"
          and body.kind == "engine.plugin_process_terminated" then
        exited = true
      end
      -- The third submit comes only after the driver sees the optimistic row.
      if not triggered and body.kind == "chat.input.submit" and body.text == "Trigger mock overflow" then
        triggered = true
        local writer_closed = fill_mag_queue(env.ts)
        record { kind = "fixture.mag_queue_burst", writer_closed = writer_closed }
      end
    end
    seen = #log
    starter_dispatch(log)
    if exited then
      -- A fixture-only PTY barrier on the real exit fact, including clean exit.
      nefor.engine.deliver("nefor-tui", nefor.json.encode({ type = "event", from = "engine",
        ts = nefor.engine.now(), body = { kind = "chat.popup", level = "info",
          title = "Fixture observed MAG exit", message = "The MAG child has exited.", source = "engine" } }))
    end
  end
end
