-- The workflows of earlier openings of a session, as its saved rows tell of them.
local T = dofile(_repo_root .. "/tests/lua/lead-workflow/harness.lua")
local json = nefor.json
local eq = T.eq

do -- only those with an end are known, in the order they started, up to the limit
  local history = require("libs.lead-workflow.terminal-history").new(2)
  local function row(from, kind, run_id, body)
    body = body or {}
    body.kind, body.run_id, body.run_name = "mag." .. kind, run_id, run_id
    history.read(from, body)
  end
  row("lead-workflow", "execute", "first")
  row("somebody", "nodes_declared", "first", { nodes = { { path = { "stranger" }, members = {} } } })
  row("mag", "nodes_declared", "first", { nodes = { { path = { "review" }, members = {} } } })
  row("mag", "nodes_declared", "first", { nodes = { { path = { "review", "reader" }, members = { "a", "b" } } } })
  row("mag", "actor_spawned", "first", { id = "a" })
  row("mag", "actor_spawned", "first", { id = "b" })
  row("mag", "actor_killed", "first", { id = "a", reason = "modification" })
  row("mag", "actor_killed", "first", { id = "b", reason = "run_complete" })
  row("lead-workflow", "execute", "second")
  row("mag", "actor_spawned", "second", { id = "undeclared" })
  row("lead-workflow", "execute", "third")
  row("agentic-loop", "execute", "the lead's own program")
  row("mag", "run_result", "the lead's own program", { status = "completed" })
  row("lead-workflow", "execute", "crashed")
  row("mag", "run_result", "third", { status = "killed" })
  row("mag", "run_result", "second", { status = "failed", error = "private" })
  row("mag", "run_result", "first", { status = "completed", result = "private" })
  row("mag", "run_result", "first", { status = "killed" })

  local first, second = table.unpack(history.recent(0))
  eq(#history.recent(0), 2)
  eq(first.run_id, "first")
  eq(first.terminal_status, "completed")
  eq(second.run_id, "second", "the one that ended first is the first to go")
  eq(#second.logical_nodes, 0, "no tree is made up")
  eq(#first.logical_nodes, 2)
  eq(first.logical_nodes[1].display_count, 1)
  eq(table.concat(first.logical_nodes[2].path, "/"), "review/reader")
  eq(first.logical_nodes[2].status, "killed", "a node stopped halfway stays stopped")
  eq(first.logical_nodes[2].display_count, 2)
  eq(first.result, nil)

  -- Newer ones take the places of the oldest.
  eq(history.recent(1)[1].run_id, "first")
  eq(#history.recent(1), 1)
  eq(#history.recent(2), 0)

  -- The sidebar gets them once all rows are read, whichever is done first.
  local shown = {}
  local give_up = assert(history.when_ready(function() error("it gave up") end))
  give_up()
  assert(history.when_ready(function(runs) shown[#shown + 1] = runs end))
  eq(#shown, 0)
  history.session_opened()
  eq(#shown[1], 2)
  eq(history.when_ready(function(runs) shown[#shown + 1] = runs end), nil)
  eq(#shown[2], 2)
end

do -- an opened session: mag-status shows them, one that crashed is unknown, and nothing starts again
  T.fresh()
  local rows = {}
  local function saved(from, body, target)
    rows[#rows + 1] = { origin = "step", target = target, payload = json.encode { type = "event", from = from, body = body } }
  end
  for _, run_id in ipairs { "mag-run-done", "mag-run-crashed" } do
    saved("lead-workflow", { kind = "mag.execute", id = run_id, run_id = run_id, run_name = run_id }, "mag")
    saved("lead-workflow", { kind = "workflow.started", run_id = run_id, request_ids = { "request" } })
    saved("mag", { kind = "mag.run_started", run_id = run_id })
  end
  saved("mag", { kind = "mag.run_result", run_id = "mag-run-done", status = "failed" })
  saved("lead-workflow", { kind = "workflow.ended", run_id = "mag-run-done", request_ids = { "request" },
    status = "failed", for_lead = true, failure = { status = "error", error = { code = "x", message = "old" } } })
  T.workflow.read_old(rows)
  T.say("sessions", { kind = "sessions.session_start", session_id = T.session_id })
  eq(#T.kinds(), 0)

  eq(T.ask("mag-status", { run_id = "mag-run-done" }).run.status, "failed")
  eq(T.ask("mag-status", { run_id = "mag-run-crashed" }).status, "run_unknown")
  eq(T.ask("mag-terminate", { run_id = "mag-run-done" }).status, "run_unknown")
  T.wait(60)
  local call = T.apply("new.mag")
  T.ended(call.run_id, "completed", {})
  local recent = T.ask("mag-status", {}).recent
  eq(recent[1].run_id, "mag-run-done")
  eq(recent[2].run_id, call.run_id)
end
