return function(case, session, roots, gate, backend)
  local emit = require("core.envelope").emit_as
  local lost = case == "verdict-first" and gate or backend
  local run = "starter-file-loss"
  local popup, seen, holding, released = nil, 0, false, false
  local route = dispatch
  local function event(entry)
    local ok, env = pcall(nefor.json.decode, entry.payload)
    if ok and type(env) == "table" and type(env.body) == "table" then return env end
  end
  local function exit(entry, b)
    return entry.origin == "engine" and b.kind == "engine.plugin_process_terminated" and b.plugin == lost
  end
  local function trigger(env)
    local b = env.body
    return (case == "verdict-first" and b.kind == "tool.file_allowed" and env.from == gate)
      or (case == "result-first" and b.kind == "tool.result" and env.from == backend and popup and b.id == popup.id)
  end
  local function stop()
    nefor.engine.deliver(lost, nefor.json.encode { type = "system", from = "engine", ts = nefor.engine.now(),
      body = { kind = "shutdown", reason = "starter loss regression", grace_ms = 100 } })
  end
  local function witness(body)
    local f = assert(io.open("file-loss-trace.jsonl", "a"))
    assert(f:write(nefor.json.encode(body), "\n")); assert(f:close())
  end
  dispatch = function(log)
    for i = seen + 1, #log do
      local env = event(log[i])
      if env and not released then
        if exit(log[i], env.body) then
          holding = case == "loss-first"
          released = not holding
        elseif trigger(env) then holding = true
        elseif env.body.kind == "fixture.stale_end" then holding, released = false, true end
      end
    end
    seen = #log
    if not holding then route(log) end
  end
  local function approve()
    emit("file-loss-fixture", nil, { kind = "tool.permission_response", id = popup.id,
      decision = "approve", args = { path = "edited.txt", old_string = "seed", new_string = "seed+edited" } })
  end
  local started, terminal, drained = false, false, false
  nefor.bus.on_event("*", function(entry)
    local env = event(entry)
    if not env then return end
    local b = env.body
    if b.kind == "tool.register" and not started then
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
    elseif exit(entry, b) then
      witness(b)
      if case == "loss-first" then
        emit(gate, nil, { kind = "tool.file_allowed", id = popup.id,
          args = { path = "edited.txt", new_string = "stale verdict" } })
        approve()
        emit("file-loss-fixture", nil, { kind = gate .. ".set_mode", mode = "auto" })
        emit("file-loss-fixture", nil, { kind = "fixture.stale_end" })
      end
    elseif b.kind == "tool.file_allowed" or b.kind == backend .. ".file.execute"
        or b.kind == "action.request" or b.kind == "action.result"
        or b.kind == "chat.tool.permission_closed" or (b.kind == "tool.result" and popup and b.id == popup.id) then
      witness(b)
      if trigger(env) then stop() end
    elseif b.kind == "mag.run_result" and b.run_id == run then
      witness(b); terminal = true
    elseif b.kind == gate .. ".mode_changed" and b.mode == "auto" then
      witness(b); drained = true
    elseif b.kind == "conversation.fact.recorded" and (b.event.kind == "tool_result_recorded" or b.event.kind == "tool_error_recorded") then
      witness(b)
    end
    if terminal and (case ~= "loss-first" or drained) then
      nefor.engine.shutdown { code = 0, reason = "starter loss fixture complete", grace_ms = 200 }
    end
  end)
end
