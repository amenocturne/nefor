return function(case, session, roots, gate, backend, agentic_loop)
  local emit = require("core.envelope").emit_as
  local delivery_failed = require("nefor.ncp_protocol").delivery_failed
  local unrelated_id = "fixture-unrelated-delivery"
  local lost = case == "verdict-first" and gate or backend
  local run = "example-file-loss"
  local popup, seen, holding, released = nil, 0, false, false
  local route = dispatch
  local held_log
  local delivery = nefor.engine.deliver
  local function observe(peer, payload)
    if peer == backend then
      local line = nefor.json.decode(payload)
      if line.operation == 'write.execute' then
        local f = assert(io.open('file-loss-trace.jsonl', 'a'))
        assert(f:write(nefor.json.encode({kind="fixture.native_write_execute", id=line.id}), "\n")); assert(f:close())
      end
      assert(line.operation ~= 'write_file')
    end
  end
  nefor.engine.deliver = function(peer, payload)
    observe(peer, payload)
    return delivery(peer, payload)
  end
  -- A drained write execute is delivered with a reply registration.
  local deliver_action = nefor.engine.deliver_action
  if deliver_action then
    nefor.engine.deliver_action = function(peer, scope, payload)
      observe(peer, payload)
      return deliver_action(peer, scope, payload)
    end
  end
  local function event(entry)
    local ok, env = pcall(nefor.json.decode, entry.payload)
    if ok and type(env) == "table" and type(env.body) == "table" then return env end
  end
  local function trigger(env)
    local b = env.body
    return (case == "verdict-first" and b.kind == "tool.file_allowed" and env.from == gate)
      or (case == "result-first" and b.kind == "tool.result" and env.from == backend and popup and b.id == popup.id)
  end
  local function stop()
    -- The lost peer ends at EOF on its stdin.
    nefor.engine.close_input(lost)
  end
  local function witness(body)
    local f = assert(io.open("file-loss-trace.jsonl", "a"))
    assert(f:write(nefor.json.encode(body), "\n")); assert(f:close())
  end
  local capability_lost = agentic_loop.capability_lost
  agentic_loop.capability_lost = function(peer, message)
    if peer == gate then witness { kind = "fixture.gate_fallback" } end
    return capability_lost(peer, message)
  end
  -- Hold MAG's rows with the routed ones, from the same trigger on.
  local mag_held = {}
  FIXTURE_ROUTING.hold_mag = function(entry)
    if released then return false end
    local env = event(entry)
    if env and trigger(env) then holding = true end
    if holding then mag_held[#mag_held + 1] = entry end
    return holding
  end
  dispatch = function(log)
    for i = seen + 1, #log do
      local env = event(log[i])
      if env and not released then
        if trigger(env) then holding = true end
      end
    end
    seen = #log
    if holding then held_log = log else route(log) end
  end
  local function approve()
    emit("file-loss-fixture", nil, { kind = "tool.permission_response", id = popup.id,
      decision = "approve", args = { path = "edited.txt", old_string = "seed", new_string = "seed+edited" } })
  end
  local started, terminal, drained = false, false, false
  local gate_failed, unrelated_failed, drain_requested = false, false, false
  nefor.bus.on_event("*", function(entry)
    local env = event(entry)
    if not env then return end
    local b = env.body
    if b.kind == "actor.handler_failed" or b.kind == "chat.interrupt_all" then
      witness(b)
    elseif b.kind == "ncp.delivery_failed" and b.peer == gate then
      witness { kind = "fixture.gate_delivery_failed", failure = b }; gate_failed = true
    elseif b.kind == "ncp.delivery_failed" and b.peer == "lead-workflow" then
      witness(b); unrelated_failed = true
    elseif b.kind == "tool.result" and b.id == unrelated_id and env.from == "lead-workflow" then
      witness { kind = "fixture.unrelated_fallback", error = b.error }
    elseif b.kind == "tool.register" and not started then
      for _, tool in ipairs(b.tools) do
        if tool.name == "write_file" then
          started = true
          emit("file-loss-fixture", nil, { kind = "mag.load", id = run, source_dir = nefor.engine.cwd(),
            entry = "file-loss.mag", module_roots = roots })
          break
        end
      end
    elseif b.kind == "mag.loaded" and (b.id == run or b.in_reply_to == run) then
      emit("file-loss-fixture", nil, { kind = "mag.execute", id = run, run_id = run, run_name = run,
        session_id = session, principal = "lead", artifact = b.artifact,
        model_snapshot = { provider = "mock-plugin", model = "mock-model", compaction_policy = { kind = "Disabled" },
          profiles = { worker = { provider = "mock-plugin", model = "mock-model", compaction_policy = { kind = "Disabled" } } } } })
    elseif b.kind == "chat.tool.permission_request" then
      popup = b; witness(b)
      if case == "loss-first" then stop() else approve() end
    elseif b.kind == "tool.file_allowed" or b.kind == backend .. ".file.execute"
        or b.kind == "action.request" or b.kind == "action.result"
        or b.kind == "chat.tool.permission_closed" or (b.kind == "tool.result" and popup and b.id == popup.id) then
      witness(b)
      if trigger(env) then stop() end
    elseif b.kind == "mag.run_complete" and b.run_id == run then
      witness { kind = b.kind }
    elseif b.kind == "mag.run_result" and b.run_id == run then
      witness(b); terminal = true
      if case == "result-first" then
        -- Drive the ordinary correlated-delivery fallback through the real bus actor.
        emit("engine", nil, delivery_failed { peer = "lead-workflow", phase = "enqueue",
          extent = "none", error_kind = "unavailable", message = "fixture delivery failed", count = 1,
          correlations = { { kind = "lead-workflow.tool.invoke", id = unrelated_id } } })
      end
    elseif b.kind == gate .. ".mode_changed" and b.mode == "auto" then
      witness(b); drained = true
    elseif b.kind == "conversation.fact.recorded" and (b.event.kind == "tool_result_recorded" or b.event.kind == "tool_error_recorded") then
      witness(b)
    end
    if b.kind == "fixture.loss_drained" then
      assert(io.open("probe-stop", "w")):close()
    elseif not drain_requested and terminal and (case ~= "loss-first" or drained)
        and (case ~= "verdict-first" or gate_failed) and (case ~= "result-first" or unrelated_failed) then
      -- Let the actor's settlement or failure report reach the observer before shutdown.
      drain_requested = true
      emit("file-loss-fixture", nil, { kind = "fixture.loss_drained" })
    end
  end)
  return function(observation, consume)
    if observation.kind ~= "exit" or observation.peer ~= lost or released then return consume(observation) end
    released, holding = true, false
    witness { kind = "fixture.process_exit", peer = observation.peer, outcome = observation.outcome }
    if held_log then route(held_log); held_log = nil end
    for _, entry in ipairs(mag_held) do FIXTURE_ROUTING.mag_receive(entry) end
    mag_held = {}
    consume(observation)
    if case == "verdict-first" then
      -- A clean exit need not produce a transport fault. Attempt delivery
      -- to the exited gate and publish the same diagnostic as NCP egress.
      local ok, err = pcall(nefor.engine.deliver, gate, nefor.json.encode { type = "event", from = "file-loss-fixture", ts = nefor.engine.now(),
        body = { kind = gate .. ".set_mode", mode = "auto" } })
      assert(not ok, "delivery to the exited gate unexpectedly succeeded")
      emit("engine", nil, delivery_failed { peer = gate, phase = "enqueue",
        extent = "none", error_kind = nefor.engine.error_kind(err), message = tostring(err),
        count = 1, correlations = {} })
    elseif case == "loss-first" then
      emit(gate, nil, { kind = "tool.file_allowed", id = popup.id,
        args = { path = "edited.txt", new_string = "stale verdict" } })
      approve()
      emit("file-loss-fixture", nil, { kind = gate .. ".set_mode", mode = "auto" })
    end
  end
end
