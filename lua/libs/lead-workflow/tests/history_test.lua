-- The workflows of earlier openings of a session, as its saved rows tell of them.
local T = dofile(_repo_root .. "/lua/libs/lead-workflow/tests/harness.lua")
local json = nefor.json
local eq = T.eq

do -- only those with an end are known, in the order they started
  local history = require("libs.lead-workflow.terminal-history").new()
  local function row(from, kind, run_id, body)
    body = body or {}
    body.kind, body.run_id, body.run_name = "mag." .. kind, run_id, run_id
    history.read(from, body)
  end
  row("lead-workflow", "execute", "first")
  row("somebody", "nodes_declared", "first", { nodes = { { path = { "stranger" }, members = {} } } })
  row("mag", "nodes_declared", "first",
    { nodes = { { path = { "review" }, members = {} }, { path = { "review", "reader" }, members = { "a", "b" } } } })
  row("mag", "actor_spawned", "first", { id = "a" })
  row("mag", "actor_spawned", "first", { id = "b" })
  row("lead-workflow", "execute", "second")
  row("mag", "actor_spawned", "second", { id = "undeclared" })
  row("lead-workflow", "execute", "third")
  row("lead", "execute", "lead")
  row("mag", "run_result", "lead", { status = "killed" })
  row("lead-workflow", "execute", "crashed")
  row("mag", "run_result", "third", { status = "killed" })
  row("mag", "run_result", "second", { status = "failed", error = "private" })
  row("mag", "run_result", "first", { status = "completed", result = "private" })
  row("mag", "run_result", "first", { status = "killed" })

  local first, second, third = table.unpack(history.ended())
  eq(#history.ended(), 3)
  eq(first.run_id, "first")
  eq(first.terminal_status, "completed")
  eq(second.run_id, "second")
  eq(third.run_id, "third")
  eq(#second.logical_nodes, 0, "no tree is made up")
  eq(#first.logical_nodes, 2)
  eq(first.logical_nodes[1].display_count, 1)
  eq(table.concat(first.logical_nodes[2].path, "/"), "review/reader")
  eq(first.logical_nodes[2].status, "done")
  eq(first.logical_nodes[2].display_count, 2)
  eq(first.result, nil)

  -- The sidebar gets them once all rows are read, whichever is done first.
  local shown = {}
  local give_up = assert(history.when_ready(function() error("it gave up") end))
  give_up()
  assert(history.when_ready(function(runs) shown[#shown + 1] = runs end))
  eq(#shown, 0)
  history.session_opened()
  eq(#shown[1], 3)
  eq(history.when_ready(function(runs) shown[#shown + 1] = runs end), nil)
  eq(#shown[2], 3)
end

do -- an opened session: mag-status shows them, one that crashed is unknown, and nothing starts again
  T.fresh()
  local rows = {}
  local function saved(from, body, target)
    rows[#rows + 1] = { origin = "step", target = target, payload = json.encode { type = "event", from = from, body = body } }
  end
  for _, run_id in ipairs { "mag-run-done", "mag-run-crashed" } do
    saved("lead-workflow", { kind = "mag.execute", id = run_id, run_id = run_id, run_name = run_id }, "mag")
    saved("lead-workflow", { kind = "workflow.started", run_id = run_id, run_name = run_id, conversation_id = "c" })
    saved("mag", { kind = "mag.run_started", run_id = run_id })
  end
  saved("mag", { kind = "mag.run_result", run_id = "mag-run-done", status = "failed" })
  saved("lead-workflow", { kind = "workflow.ended", run_id = "mag-run-done", run_name = "mag-run-done", conversation_id = "c" })
  T.workflow.read_old(rows)
  T.say("sessions", { kind = "sessions.session_start", session_id = T.session_id })
  eq(#T.kinds(), 0)

  eq(T.ask("mag-status", { run_id = "mag-run-done" }).run.status, "failed")
  eq(T.ask("mag-status", { run_id = "mag-run-crashed" }).status, "run_unknown")
  eq(T.ask("mag-terminate", { run_id = "mag-run-done" }).status, "run_unknown")
  T.wait(60)
  local call = T.apply("new.mag")
  T.ended(call.run_id, "completed", {})
  local ended = T.ask("mag-status", {}).ended
  eq(ended[1].run_id, "mag-run-done")
  eq(ended[2].run_id, call.run_id)
end

do -- The same attempts, however the caller hears of the end or reads it later.
  local tree = {
    { path = { "work" }, members = {} },
    { path = { "work", "task" }, members = { "review.task" } },
    { path = { "work", "model" }, members = { "review.llm" } },
    { path = { "work", "checks" }, members = { "check" } },
    { path = { "work", "verdict" }, members = { "exit" } },
    { path = { "work", "revise" }, members = { "again" } },
  }
  local program = T.program({
    { "review.task", "task" }, { "review.llm", "llm", { tools = {} } },
    { "check", "shell-script", { script = "make test" } }, { "exit", "exit-code" }, { "again", "repeat" },
  }, tree)
  for _, start in ipairs { T.apply, T.start } do
    T.fresh()
    local call = start("check.mag", { program = program })
    local rows = {}
    local function record(from, body)
      body.run_id = call.run_id
      rows[#rows + 1] = { origin = "step", payload = json.encode { type = "event", from = from, body = body } }
      if from == "mag" then T.say(from, body) end
    end
    local function fired(id) record("mag", { kind = "mag.firing", id = id }) end
    local function output(actor, wire, value)
      record("mag", { kind = "mag.arrival", from = actor, wire = wire, value = { value = value } })
    end
    record("lead-workflow", call.execute)
    record("mag", { kind = "mag.nodes_declared", nodes = tree })
    for _, actor in ipairs(program.program.actors) do
      record("mag", { kind = "mag.actor_spawned", id = actor.id, factory = actor.factory })
    end
    for i, verdict in ipairs { "Failed", "Failed", "Accepted" } do
      fired("review.task")
      fired("review.llm")
      fired("review.llm")
      fired("check")
      record("mag", { kind = "mag.actor_busy", id = "check", at_ms = i * 1000 })
      record("mag", { kind = "mag.actor_idle", id = "check", at_ms = i * 1000 + 200 })
      local ending = i == 1 and { constructor = "ProcessTimedOut", value = { milliseconds = 200 } }
        or { constructor = "ProcessExited", value = { code = i == 2 and 3 or 7 } }
      output("check", "nefor.process.Result", { termination = ending, stdout = "private" })
      output("exit", "nefor.process.Outcome", { constructor = verdict })
      output("again", "nefor.repeat.Result", { constructor = i == 3 and "Over" or "Again" })
    end
    record("mag", { kind = "mag.run_result", status = "completed", result = { text = "ok" } })
    local shown = call.result().output.workflow_tree
    if start == T.start then
      eq(shown, "- work\n  - task\n  - model\n  - checks\n  - verdict\n  - revise")
      local _, reply = T.told(call.run_id)
      shown = reply.after
    end
    T.has(shown, "task ×3")
    T.has(shown, "checks ×3 · exit 3 ×1, exit 7 ×1, timeout 200ms ×1 (0.6s active)")
    T.has(shown, "verdict · Accepted ×1, Failed ×2")
    T.has(shown, "revise · retries ×2")
    assert(not shown:find("model") and not shown:find("private"))
    local function status() return T.ask("mag-status", { run_id = call.run_id }).run end
    local nodes = status().nodes
    eq(nodes[1].counts.firings, 3)
    eq(nodes[2].counts, nil)
    T.same(nodes[4].counts, { Accepted = 1, Failed = 2 })
    eq(nodes[5].counts.retries, 2)
    T.fresh()
    T.workflow.read_old(rows)
    local restored = status().logical_nodes
    for i, node in ipairs(nodes) do T.same(restored[i + 1].counts, node.counts) end
    local projected = require("nefor.mag_run_projection").build_nodes { terminal_logical_nodes = restored }
    T.same(projected[1].children[4].counts, nodes[4].counts)
  end
end

do -- Teardown retires a finished command, the one that failed, and a busy sibling.
  T.fresh()
  local actors = { "compile", "test", "lint" }
  local steps, tree = {}, { { path = { "build" }, members = {} } }
  for i, id in ipairs(actors) do
    steps[i] = { id, "shell-script", { script = "make " .. id } }
    tree[i + 1] = { path = { "build", id }, members = { id } }
  end
  local call = T.apply("build.mag", { program = T.program(steps, tree) })
  local rows = {}
  local function event(from, body)
    body.run_id = call.run_id
    rows[#rows + 1] = { origin = "step", payload = json.encode { type = "event", from = from, body = body } }
    if from == "mag" then T.say(from, body) end
  end
  event("lead-workflow", call.execute)
  event("mag", { kind = "mag.nodes_declared", nodes = tree })
  for _, id in ipairs(actors) do
    event("mag", { kind = "mag.actor_spawned", id = id, factory = "nefor.factory.shell-script" })
    event("mag", { kind = "mag.firing", id = id })
    event("mag", { kind = "mag.actor_busy", id = id })
  end
  for _, id in ipairs { "compile", "test" } do
    event("mag", { kind = "mag.actor_idle", id = id })
    event("mag", { kind = "mag.arrival", from = id, wire = "nefor.process.Result",
      value = { value = { termination = { constructor = "ProcessExited", value = { code = 0 } } } } })
  end
  event("mag", { kind = "mag.firing", id = "test" })
  event("mag", { kind = "mag.actor_busy", id = "test" })
  event("mag", { kind = "mag.actor_idle", id = "test" })
  event("mag", { kind = "mag.run_failed", from = "test", failure = "external-node", error = "spawn failed" })
  for _, id in ipairs(actors) do
    event("mag", { kind = "mag.actor_killed", id = id, reason = "run_failed" })
  end
  event("mag", { kind = "mag.run_result", status = "failed", error = "spawn failed" })
  local shown = call.result().error
  T.has(shown, "✗ build")
  T.has(shown, "✓ compile ×1 · exit 0 ×1")
  T.has(shown, "✗ test ×2 · exit 0 ×1")
  T.has(shown, "⊗ lint ×1")
  local function status() return T.ask("mag-status", { run_id = call.run_id }).run end
  local live = status().nodes
  T.fresh()
  T.workflow.read_old(rows)
  local saved = status().logical_nodes
  for i, expected in ipairs { "done", "failed", "killed" } do
    eq(live[i].status, expected, actors[i])
    eq(saved[i + 1].status, expected, actors[i])
    T.same(saved[i + 1].counts, live[i].counts)
  end
end

-- An agent can answer without tools. Teardown must distinguish those unused
-- tools from a tool call still running when a different step failed.
for _, tool_running in ipairs { false, true } do
  T.fresh()
  local tree = {
    { path = { "worker" }, members = { "worker.nudges" } },
    { path = { "worker", "task" }, members = { "worker.task" } },
    { path = { "worker", "llm" }, members = { "worker.llm" } },
    { path = { "worker", "tools" }, members = { "worker.tools" } },
    { path = { "test" }, members = { "test" } },
  }
  local program = T.program({
    { "worker.nudges", "nudges" }, { "worker.task", "task" },
    { "worker.llm", "llm", { tools = {} } },
    { "worker.tools", "tools", { tools = {}, tool_approval_policy = { constructor = "Default" } } },
    { "test", "shell-script", { script = "make test" } },
  }, tree)
  local call = T.apply("worker.mag", { program = program })
  local saved = require("libs.lead-workflow.terminal-history").new()
  saved.read("lead-workflow", call.execute)
  local function event(kind, fields)
    fields.run_id, fields.at_ms = call.run_id, 100
    T.mag(kind, fields)
    saved.read("mag", fields)
  end
  event("nodes_declared", { nodes = tree })
  for _, actor in ipairs(program.program.actors) do
    event("actor_spawned", { id = actor.id, factory = actor.factory })
    if actor.id ~= "worker.tools" or tool_running then
      event("firing", { id = actor.id })
      event("actor_busy", { id = actor.id })
      if actor.id ~= "worker.tools" then event("actor_idle", { id = actor.id }) end
    end
  end
  event("run_failed", { from = "test", failure = "external-node", error = "spawn failed" })
  for _, actor in ipairs(program.program.actors) do
    event("actor_killed", { id = actor.id, reason = "run_failed" })
  end
  event("run_result", { status = "failed", error = "spawn failed" })
  T.has(call.result().error, tool_running and "⊗ worker" or "✓ worker")
  T.has(call.result().error, "✓ task ×1")
  T.has(call.result().error, "✗ test ×1")
  local expected = tool_running and "killed" or "done"
  local restored = saved.ended()[1].logical_nodes
  eq(restored[1].status, expected)
  local projected = require("nefor.mag_run_projection").build_nodes { terminal_logical_nodes = restored }
  eq(projected[1].status, expected)
end
