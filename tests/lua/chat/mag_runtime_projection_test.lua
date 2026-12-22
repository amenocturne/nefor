-- Feed MAG and capability facts to the chat controller, then read the run
-- records the sidebar and the inspector draw from.
local controller = require("frontend.chat.controller")
local inspector_state = require("frontend.chat.inspector_state")
local run_panel = require("frontend.chat.run_panel")
local run_projection = require("nefor.mag_run_projection")

local now = 0
tui = { now_ms = function() return now end }
local update = controller.build()

local function on(state, kind, msg, at)
  now, msg.kind = at, kind
  return (update(msg, state))
end
local function started(run, principal, state)
  return on(state or require("frontend.chat.state").new(), "mag.run_started",
    { run_id = run, run_name = run, principal = principal or "lead" }, 0)
end
local function spawned(state, run, id, factory, at, spec)
  return on(state, "mag.actor_spawned", { run_id = run, id = id, factory = factory, spec = spec }, at)
end
local function declare(state, run, nodes)
  return on(state, "mag.nodes_declared", { run_id = run, nodes = nodes }, now)
end
local function busy(state, run, id, at) return on(state, "mag.actor_busy", { run_id = run, id = id }, at) end
local function idle(state, run, id, at) return on(state, "mag.actor_idle", { run_id = run, id = id }, at) end
local function killed(state, run, id, at, reason)
  return on(state, "mag.actor_killed", { run_id = run, id = id, reason = reason }, at)
end
local function completed(state, run, at) return on(state, "mag.run_complete", { run_id = run }, at) end
local function failed(state, run, at, from, message)
  return on(state, "mag.run_failed", { run_id = run, from = from, failure = "actor", error = message }, at)
end
local function arrival(state, msg, at) return on(state, "mag.arrival", msg, at) end

local function eq(actual, expected, message)
  if actual ~= expected then
    error((message or "values differ") .. ": expected " .. tostring(expected)
      .. ", got " .. tostring(actual), 2)
  end
end

local durations = {
  { 0, "00s" }, { 999, "00s" }, { 1000, "01s" }, { 9000, "09s" },
  { 99000, "99s" }, { 100000, "01m" }, { 5999000, "99m" },
  { 6000000, "01h" }, { 359999000, "99h" }, { 360000000, "04d" },
  { 99 * 86400000, "99d" }, { 1000 * 86400000, "99d" },
}
for _, case in ipairs(durations) do
  eq(run_panel.fmt_elapsed_ms(case[1]), case[2], "fixed-width sidebar duration")
end

local wall_clock_durations = {
  { 0, "0s" }, { 2999, "2s" }, { 42000, "42s" },
  { 7 * 60000 + 12000, "07m 12s" },
  { 3600000 + 5000, "01h 00m 05s" },
  { 86400000 + 3 * 3600000 + 10 * 60000 + 15000, "01d 03h 10m 15s" },
}
for _, case in ipairs(wall_clock_durations) do
  eq(require("frontend.chat.chat_format").format_wall_clock_duration_ms(case[1]), case[2],
    "detailed wall-clock duration")
end

eq(run_projection.member_label("lead", "lead.entry"), "entry",
  "member label is relative to its exact parent")
eq(run_projection.member_label("lead", "leader.entry"), "leader.entry",
  "similarly named unrelated ids retain their canonical label")
eq(run_projection.member_label("lead", "other.lead.entry"), "other.lead.entry",
  "arbitrary prefixes are not stripped")

local state = require("frontend.chat.state").new()
eq(busy(state, "unknown", "worker.entry", 0), state,
  "activity for an unknown run leaves the panel unchanged")
state = started("run")
state = spawned(state, "run", "worker.entry", "entry", 100)
state = on(state, "mag.actor_ready", { run_id = "run", id = "worker.entry" }, 110)

local group = run_projection.build_nodes(state.runs.run)[1]
eq(group.status, "pending", "constructed actor stays pending until first activation")
eq(group.first_start, nil, "spawn queue is not active time")

local observed_only = run_projection.build_nodes({
  nodes = {
    ["workflow.llm"] = { status = "pending", seq = 1 },
    ["workflow.run-tool"] = { status = "pending", seq = 2 },
  },
})
eq(#observed_only, 2, "fallback projection exposes each observed actor directly")
eq(#observed_only[1].children, 0,
  "fallback projection does not invent composite helper rows")

state = busy(state, "run", "worker.entry", 1000)
group = run_projection.build_nodes(state.runs.run)[1]
eq(group.status, "running", "busy actor makes its logical node active")
eq(group.first_start, 1000, "active time begins at first busy transition")

state = idle(state, "run", "worker.entry", 1500)
state = busy(state, "run", "worker.entry", 2000)
state = completed(state, "run", 2500)
group = run_projection.build_nodes(state.runs.run)[1]
eq(group.last_finish, 2500, "completion closes an activation still working")
eq(group.active_ms, 1000, "logical node excludes the idle gap between yellow intervals")

local settled_state = started("run")
settled_state = spawned(settled_state, "run", "worker.entry", "entry", 100)
settled_state = busy(settled_state, "run", "worker.entry", 1000)
settled_state = idle(settled_state, "run", "worker.entry", 1500)
settled_state = completed(settled_state, "run", 10000)
group = run_projection.build_nodes(settled_state.runs.run)[1]
eq(group.last_finish, 1500, "run completion does not add downstream wait time")
eq(group.active_ms, 500, "logical node excludes downstream wait time")

local overlap = started("run")
overlap = spawned(overlap, "run", "worker.llm", "llm", 0)
overlap = spawned(overlap, "run", "worker.run-tool", "tool", 0)
local fallback_overlap = overlap
overlap = busy(overlap, "run", "worker.llm", 1000)
overlap = busy(overlap, "run", "worker.run-tool", 1200)
overlap = idle(overlap, "run", "worker.llm", 1500)
overlap = idle(overlap, "run", "worker.run-tool", 1700)
group = run_projection.build_nodes(overlap.runs.run)[1]
eq(group.active_ms, 500, "opaque actor fallback keeps its own interval")
eq(run_projection.build_nodes(overlap.runs.run)[2].active_ms, 500, "second fallback actor keeps its own interval")
overlap = declare(fallback_overlap, "run", {
  { path = { "worker" }, members = { "worker.llm", "worker.run-tool" } },
})
overlap = busy(overlap, "run", "worker.llm", 1000)
overlap = busy(overlap, "run", "worker.run-tool", 1200)
overlap = idle(overlap, "run", "worker.llm", 1500)
overlap = idle(overlap, "run", "worker.run-tool", 1700)
eq(run_projection.build_nodes(overlap.runs.run)[1].active_ms, 700, "declared overlapping members count as one logical interval")

local hierarchy = started("nested")
hierarchy = declare(hierarchy, "nested", {
  { path = { "camera-stage" }, members = {} },
  { path = { "camera-stage", "agent" }, members = {} },
  { path = { "camera-stage", "agent", "llm" }, members = { "camera.llm" } },
  { path = { "camera-stage", "retry" }, members = { "camera.retry" } },
  { path = { "result" }, members = { "workflow.result" } },
})
hierarchy = spawned(hierarchy, "nested", "camera.llm", "llm", 1)
hierarchy = spawned(hierarchy, "nested", "camera.retry", "retry", 2)
hierarchy = spawned(hierarchy, "nested", "workflow.result", "output", 3)
local roots = run_projection.build_nodes(hierarchy.runs.nested)
eq(#roots, 2, "run header exposes direct logical children without a wrapper node")
eq(roots[1].name, "camera-stage", "best-effort linearization starts at the entry stage")
eq(roots[2].name, "result", "best-effort linearization ends at the terminal node")
eq(roots[1].children[1].name, "agent", "a compound stage preserves its agent child")
eq(roots[1].children[2].name, "retry", "cycle feedback remains after the forward agent step")
eq(roots[1].children[1].children[1].name, "llm",
  "recursive hierarchy expands beyond one level")

local function actor_node(status)
  local node = { status = status }
  if status == "working" or status == "running" then node.started_at_ms = 10 end
  if status == "idle" then node.started_at_ms, node.settled_at_ms = 10, 20 end
  if status == "done" or status == "failed" or status == "error"
      or status == "killed" or status == "skipped" then
    node.finished_at_ms = 20
  end
  return node
end

local function project(logical_nodes, actor_statuses, run_status)
  local nodes = {}
  for actor_id, status in pairs(actor_statuses or {}) do
    nodes[actor_id] = actor_node(status)
  end
  return run_projection.build_nodes({
    logical_nodes = logical_nodes,
    nodes = nodes,
    completed_at_ms = run_status and 30 or nil,
    status = run_status,
  })
end

local settled_children = project({
  { path = { "parallel" }, members = {} },
  { path = { "parallel", "left" }, members = { "left.actor" } },
  { path = { "parallel", "right" }, members = { "right.actor" } },
}, {
  ["left.actor"] = "idle",
  ["right.actor"] = "done",
})[1]
eq(settled_children.status, "done",
  "settled logical children complete an explicit composite")
eq(#settled_children.children, 2, "composite retains its direct logical child count")
eq(#settled_children.members, 2, "composite members remain its explicit actors")

local recursive = project({
  { path = { "root" }, members = {} },
  { path = { "root", "child" }, members = {} },
  { path = { "root", "child", "leaf" }, members = { "leaf.actor" } },
}, { ["leaf.actor"] = "working" })[1]
eq(recursive.status, "running", "working grandchild makes the root running")
eq(recursive.children[1].status, "running", "working grandchild makes its parent running")
eq(recursive.children[1].children[1].status, "running", "working leaf is running")

recursive = project({
  { path = { "root" }, members = {} },
  { path = { "root", "child" }, members = {} },
  { path = { "root", "child", "leaf" }, members = { "leaf.actor" } },
}, { ["leaf.actor"] = "idle" })[1]
eq(recursive.status, "done", "settled grandchild completes every ancestor")
eq(recursive.children[1].status, "done", "settled grandchild completes its parent")
eq(recursive.children[1].children[1].status, "done", "settled leaf is done")

local composite_cases = {
  { "done+pending", "done", "pending", "pending" },
  { "failed+working", "failed", "working", "running" },
  { "killed+working", "killed", "working", "running" },
  { "done+done", "done", "done", "done" },
  { "done+killed", "done", "killed", "killed" },
  { "done+failed", "done", "failed", "failed" },
  { "failed+killed", "failed", "killed", "failed" },
}
for _, case in ipairs(composite_cases) do
  local root = project({
    { path = { "root" }, members = {} },
    { path = { "root", "one" }, members = { "one" } },
    { path = { "root", "two" }, members = { "two" } },
  }, { one = case[2], two = case[3] })[1]
  eq(root.status, case[4], "composite state " .. case[1])
end

for _, case in ipairs({
  { "idle", "done" }, { "failed", "failed" }, { "killed", "killed" },
}) do
  local leaf = project({
    { path = { "leaf" }, members = { "executed", "inactive-alternative" } },
  }, { executed = case[1], ["inactive-alternative"] = "pending" })[1]
  eq(leaf.status, case[2],
    "never-started alternative does not override executed leaf outcome " .. case[1])
end

local looping = started("loop")
looping = declare(looping, "loop", {
  { path = { "root" }, members = {} },
  { path = { "root", "leaf" }, members = { "loop.actor" } },
})
looping = spawned(looping, "loop", "loop.actor", "fixture", 1)
looping = busy(looping, "loop", "loop.actor", 10)
looping = idle(looping, "loop", "loop.actor", 20)
eq(run_projection.build_nodes(looping.runs.loop)[1].status, "done",
  "idle loop actor settles leaf and ancestors")
looping = busy(looping, "loop", "loop.actor", 30)
eq(run_projection.build_nodes(looping.runs.loop)[1].status, "running",
  "later busy event reopens leaf and ancestors")
looping = idle(looping, "loop", "loop.actor", 40)
eq(run_projection.build_nodes(looping.runs.loop)[1].status, "done",
  "later idle event settles leaf and ancestors again")

local function terminal_fixture(id)
  local fixture = started(id)
  fixture = declare(fixture, id, {
    { path = { "leaf" }, members = { id .. ".actor" } },
  })
  return spawned(fixture, id, id .. ".actor", "fixture", 1)
end

local successful = terminal_fixture("successful")
successful = completed(successful, "successful", 10)
eq(run_projection.build_nodes(successful.runs.successful)[1].status, "done",
  "successful run completes an untouched leaf")
successful = killed(successful, "successful", "successful.actor", 11,
  "run_complete")
eq(run_projection.build_nodes(successful.runs.successful)[1].status, "done",
  "successful teardown cannot repaint a completed leaf")

-- The kernel tears a finished run down actor by actor. That says nothing new
-- about how or when its actors ended, wherever they are shown.
do
  local display = tui
  tui = setmetatable({ now_ms = function() return now end },
    { __index = require("libs.tui.primitives") })
  local shown = started("run", "subagent")
  shown = spawned(shown, "run", "shell", "shell-script", 0)
  shown = busy(shown, "run", "shell", 1000)
  shown = completed(shown, "run", 1700)
  shown = killed(shown, "run", "shell", 1900, "run_complete")
  local node = shown.runs.run.nodes.shell
  eq(node.status, "done", "teardown keeps the outcome")
  eq(node.finished_at_ms, 1700, "teardown keeps the finish time")
  eq(node.settled_at_ms, 1700, "teardown keeps the end of the work")
  local function text(widget)
    local out = { widget.content }
    for _, child in ipairs(widget.children or { widget.child }) do out[#out + 1] = text(child) end
    return table.concat(out, "\n")
  end
  shown.focus = "sidebar"
  shown = on(shown, "key.space", {}, 1900)
  local inspector = text(require("frontend.chat.popups").view(shown))
  assert(inspector:find("shell=done", 1, true), inspector)
  tui = display
end

-- A newer completed run takes an older one off the record, even while the
-- inspector is open on one of its agents.
do
  local display = tui
  tui = setmetatable({ now_ms = function() return now end, scroll_reveal = function() end },
    { __index = require("libs.tui.primitives") })
  local shown = started("first", "subagent")
  shown = spawned(shown, "first", "worker.llm", "llm", 1)
  shown.focus = "sidebar"
  shown = on(shown, "key.down", {}, 2)
  shown = on(shown, "key.space", {}, 2)
  eq(shown.popup.actor_ids[1], "worker.llm", "the inspector is open on the agent")
  shown = completed(shown, "first", 3)
  shown = started("second", "subagent", shown)
  shown = completed(shown, "second", 10)
  shown = on(shown, "chat.toast", { text = "later" }, 10 + run_panel.LINGER_MS + 1)
  eq(shown.runs.first, nil, "only the newest completed run is kept")
  eq(shown.popup.run_id, "first", "the inspector stays open")
  local function find(widget, text)
    if type(widget.content) == "string" and widget.content:find(text, 1, true) then return true end
    for _, child in ipairs(widget.children or { widget.child }) do
      if find(child, text) then return true end
    end
    return false
  end
  assert(find(require("frontend.chat.popups").view(shown), "No observed activity yet."))
  tui = display
end

local failed_run = terminal_fixture("failed-run")
failed_run = failed(failed_run, "failed-run", 10, "failed-run.actor", "boom")
eq(run_projection.build_nodes(failed_run.runs["failed-run"])[1].status, "failed",
  "failed run fails an untouched leaf")

for _, reason in ipairs({ "killed", "reaped" }) do
  local killed_run = terminal_fixture(reason)
  killed_run = killed(killed_run, reason, reason .. ".actor", 10, reason)
  eq(run_projection.build_nodes(killed_run.runs[reason])[1].status, "killed",
    reason .. " teardown keeps the leaf killed")
end

local stage_key = run_projection.path_key({ "camera-stage" })
local agent_key = run_projection.path_key({ "camera-stage", "agent" })
hierarchy.runs.nested.unfolded = { [stage_key] = true, [agent_key] = true }
local hierarchy_rows = run_panel.row_model(hierarchy, 4)
eq(#hierarchy_rows, 6, "expanded recursive hierarchy contributes one row per visible node")
eq(hierarchy_rows[2].logical_node.name, "camera-stage", "first workflow row is the stage")
eq(hierarchy_rows[3].logical_node.name, "agent", "expansion reveals local child names")
eq(hierarchy_rows[4].logical_node.name, "llm", "nested expansion reveals the agent internals")
eq(hierarchy_rows[5].logical_node.name, "retry", "the stage sibling follows the expanded agent")
eq(hierarchy_rows[6].logical_node.name, "result", "the terminal root remains visible")

-- A worker whose answer is held back waits; it isn't done.
do
  local held = started("workflow", "subagent", started("outer", "subagent"))
  held = declare(held, "outer", { { path = { "worker" }, members = { "worker.inbox", "worker.tools" } } })
  for _, name in ipairs({ "inbox", "tools" }) do
    local id = "worker." .. name
    held = idle(busy(spawned(held, "outer", id, name, 1), "outer", id, 2), "outer", id, 3)
  end
  held = on(held, "tool-gate.tool.invoke", { gate = "tool-gate", id = "apply", name = "mag-apply", args = {},
    invocation = { run_id = "outer", actor_id = "worker.tools", capability_id = "apply" } }, 4)
  held = on(held, "tool.result", { id = "apply", output = { status = "executing", run_id = "workflow" } }, 4)
  local function decide(outcome, dispatch, at)
    held = arrival(held, { run_id = "outer", arrival_id = "decision-" .. at, from = "worker.inbox",
      wire = "nefor.nudges.Decision", value = { value = { { constructor = outcome }, { constructor = dispatch } } } }, at)
    local rows = run_panel.row_model(held, at)
    return rows[2].logical_node.status, rows[1].done
  end
  local ids = { "worker.inbox", "worker.tools" }
  local status, done = decide("Pending", "Held", 5)
  eq(status, "waiting"); eq(done, 0, "a waiting worker isn't counted as finished")
  eq(inspector_state.started_runs(held, held.runs.outer, ids)[1].run_id, "workflow")
  held = completed(held, "workflow", 6)
  eq(#inspector_state.started_runs(held, held.runs.outer, ids), 0)
  status, done = decide("Answer", "Held", 7)
  eq(status, "done"); eq(done, 1)
end

local preview = started("run", "subagent")
preview = spawned(preview, "run", "worker.entry", "entry", 100)
preview = spawned(preview, "run", "worker.llm", "llm", 100, {
  params = { system = "base instructions\n\n---\n\nImplement the focused change." },
})
eq(inspector_state.node(preview, "run", "worker.llm").started_at_ms, nil,
  "preview spawn does not start active time")
preview = arrival(preview, {
  run_id = "run", arrival_id = "agent-result", from = "worker.llm",
  wire = "nefor.agent.Result", semantic_type_id = "sha256:answer",
  semantic_type = { kind = "named", name = "nefor.contracts.FinalAnswer" },
  constructor_id = "sha256:answer", value = { content = "Canonical answer" },
}, 900)
local typed_result = inspector_state.agent_result(preview, "run", "worker")
eq(typed_result.value.content, "Canonical answer", "agent typed result is retained")
eq(typed_result.arrival_id, "agent-result", "agent result keeps provenance")
local late_failure = failed(preview, "run", 950, "worker.llm", "late run failure")
eq(inspector_state.agent_result(late_failure, "run", "worker").value.content, "Canonical answer",
  "typed output takes precedence over retained run failure")
preview = busy(preview, "run", "worker.llm", 1000)
preview = idle(preview, "run", "worker.llm", 1500)
preview = completed(preview, "run", 10000)
local llm = inspector_state.node(preview, "run", "worker.llm")
eq(llm.started_at_ms, 1000, "preview active time begins at busy")
eq(llm.settled_at_ms, 1500, "preview preserves last activity boundary")
eq(llm.finished_at_ms, 10000, "the end of the run ends its actors")
eq(run_projection.build_nodes(preview.runs.run)[2].active_ms, 500, "the node counts only its activation")

local is_agent, assignment = inspector_state.agent_assignment(preview, "run", "worker")
eq(is_agent, true, "standard logical agent is recognized by its llm member")
eq(assignment, "Implement the focused change.", "delegated system overlay is exposed")

local source = started("run", "subagent")
source = spawned(source, "run", "lead.entry", "entry", 0)
source = spawned(source, "run", "lead.llm", "llm", 0, {
  params = { system = "base instructions\n\n---\n\n# Runtime Context\n\nworkspace" },
})
source = arrival(source, {
  run_id = "run", arrival_id = "arrival", from = "lead.entry", wire = "out",
  value = { messages = { {
    role = "user", content = { value = { prompt = "Analyze the session." } },
  } } },
}, 1)
is_agent, assignment = inspector_state.agent_assignment(source, "run", "lead")
eq(is_agent, true)
eq(assignment, "Analyze the session.", "source agent assignment comes from its user arrival")

is_agent, assignment = inspector_state.agent_assignment(source, "run", "plain")
eq(is_agent, false, "arbitrary MAG nodes do not get an agent assignment section")
eq(assignment, nil)

local task = started("task-run", "subagent")
local local_request_type = { kind = "named", name = "workflow.LocalRequest",
  body = { kind = "record", fields = {
    { name = "prompt", type = { kind = "primitive", name = "String" } },
  } },
}
task = spawned(task, "task-run", "task", "source", 0, {
  params = { value = { prompt = "Full human task prompt" }, value_type = "sha256:task" },
  output_type = local_request_type,
})
local authored_task = inspector_state.node(task, "task-run", "task").last_output
eq(authored_task.value.prompt, "Full human task prompt", "typed source value is retained before firing")
eq(authored_task.semantic_type_id, "sha256:task")
eq(authored_task.semantic_type, local_request_type,
  "source preview preserves the compiler-supplied local type descriptor")

local untyped = spawned(task, "task-run", "untyped", "source", 0, {
  params = { value = { prompt = "looks task-shaped" }, value_type = "sha256:unknown" },
})
eq(inspector_state.node(untyped, "task-run", "untyped").last_output.semantic_type, nil,
  "prompt-shaped values never fabricate nominal Task evidence")
task = arrival(task, {
  run_id = "task-run", arrival_id = "task-arrival", from = "task",
  wire = "nefor.graph.Value", semantic_type_id = "sha256:task",
  semantic_type = local_request_type,
  constructor_id = "sha256:task", value = { prompt = "Full human task prompt" },
}, 1)
task = completed(task, "task-run", 2)
local emitted_task = inspector_state.node(task, "task-run", "task").last_output
eq(emitted_task.value.prompt, "Full human task prompt", "typed Task survives arrival and finish")
eq(emitted_task.arrival_id, "task-arrival", "source keeps exact emitted provenance")

local failed_agent = started("failed", "subagent")
failed_agent = spawned(failed_agent, "failed", "worker.llm", "llm", 0)
failed_agent = failed(failed_agent, "failed", 1, "worker.llm", "provider disconnected")
eq(inspector_state.agent_result(failed_agent, "failed", "worker").value,
  "provider disconnected", "run failure is the no-result fallback")

local function capability_values(projected)
  return inspector_state.node(projected, "run", "worker.run-tool").streams.capability or {}
end

local function invocation(capability_id)
  return {
    run_id = "run", actor_id = "worker.run-tool", run_scope = "scope",
    capability_id = capability_id, principal = "subagent",
  }
end

local capabilities = started("run", "subagent")
capabilities = spawned(capabilities, "run", "worker.run-tool", "tool", 0)
local function observe(projected, body, at_ms)
  return on(projected, body.kind, body, at_ms)
end
local function invoke(id, name, args)
  return { kind = "tool-gate.tool.invoke", gate = "tool-gate", id = id, name = name, args = args,
    invocation = invocation(id) }
end
-- Which calls are admitted, and only once, is inspector_feed's job.
capabilities = observe(capabilities, invoke("scope/process-1", "process.exec", { command = { "printf", "same" } }), 1)
capabilities = observe(capabilities, { kind = "tool.result", id = "scope/process-1", result = "same" }, 4)
eq(#capability_values(capabilities), 2, "a call and its result are two activities")
capabilities = observe(capabilities, invoke("scope/read-1", "read_file", { path = "same" }), 7)
capabilities = observe(capabilities, invoke("scope/read-2", "read_file", { path = "same" }), 9)
eq(#capability_values(capabilities), 4, "identical-looking calls stay separate")

capabilities = observe(capabilities, { kind = "tool.stream", id = "scope/read-2", stream = "stdout", text = "same" }, 10)
capabilities = observe(capabilities, { kind = "tool.stream", id = "scope/read-2", stream = "stdout", text = "same" }, 11)
eq(#capability_values(capabilities), 5,
  "adjacent chunks from the same terminal stream coalesce")
eq(capability_values(capabilities)[5].value.text, "samesame",
  "coalescing preserves byte order across chunks")
capabilities = observe(capabilities, { kind = "tool.stream", id = "scope/read-2", stream = "stderr", text = "warn" }, 12)
capabilities = observe(capabilities, { kind = "tool.stream", id = "scope/read-2", stream = "stdout", text = "tail" }, 13)
eq(#capability_values(capabilities), 7,
  "stream changes remain separate chronological activity")
eq(capability_values(capabilities)[6].value.kind, "stderr")
eq(capability_values(capabilities)[7].value.text, "tail")

local batches = started("run", "subagent")
batches = spawned(batches, "run", "worker.run-tool", "nefor.factory.run-tool", 0)
local function fire_batch(projected, arrival_id, at_ms)
  projected = arrival(projected, {
    run_id = "run", arrival_id = arrival_id, from = "worker.llm",
    wire = "generic-tool.ToolCalls", value = { calls = {} },
  }, at_ms)
  return on(projected, "mag.firing", {
    run_id = "run", id = "worker.run-tool", firing_id = "firing:" .. arrival_id, port = "calls", shape = "single",
    arrivals = { { arrival_id = arrival_id, wire = "generic-tool.ToolCalls" } },
  }, at_ms)
end
eq(#inspector_state.latest_tool_batch(inspector_state.node(batches, "run", "worker.run-tool")), 0,
  "never-fired run-tool has an explicit empty latest batch")
batches = fire_batch(batches, "tool-calls:1", 1)
batches = observe(batches, invoke("old-1", "old-tool", {}), 2)
eq(#inspector_state.latest_tool_batch(inspector_state.node(batches, "run", "worker.run-tool")), 1,
  "one invocation renders normally")
batches = fire_batch(batches, "tool-calls:2", 4)
batches = observe(batches, invoke("new-1", "first", {}), 5)
batches = observe(batches, invoke("new-2", "second", {}), 6)
batches = observe(batches, {
  kind = "tool.stream", id = "new-2", stream = "stdout", text = "second-stream",
}, 7)
batches = observe(batches, { kind = "tool.result", id = "new-2", output = "second-result" }, 8)
local latest = inspector_state.latest_tool_batch(inspector_state.node(batches, "run", "worker.run-tool"))
eq(#latest, 4, "latest batch includes every invocation and matching activity")
eq(latest[1].value.value.id, "new-1", "invocation order selects the first call")
eq(latest[2].value.value.id, "new-2", "invocation order selects the second call")
eq(latest[3].value.text, "second-stream", "stream follows its invocation")
eq(latest[4].value.value.output, "second-result", "result follows its invocation")
batches = observe(batches, { kind = "tool.result", id = "old-1", output = "late-old" }, 9)
latest = inspector_state.latest_tool_batch(inspector_state.node(batches, "run", "worker.run-tool"))
eq(#latest, 4, "late prior result cannot change the selected latest batch")
eq(latest[1].value.value.id, "new-1", "prior batch remains hidden after late result")

-- Model receipts use the same projection as the sidebar. Successful receipts
-- show top-level active time only; failed receipts retain the branch that was
-- active when termination landed.
local terminal = {
  status = "completed",
  logical_nodes = {
    { path = { "build" }, members = {} },
    { path = { "build", "worker" }, members = { "worker.llm" } },
  },
  nodes = { ["worker.llm"] = { status = "done", started_at_ms = 100, completed_at = 600 } },
  group_activity = {
    [run_projection.path_key({ "build" })] = { active_ms = 500 },
    [run_projection.path_key({ "build", "worker" })] = { active_ms = 500 },
  },
}
local success_tree = run_projection.format_tree(terminal, 600, true)
eq(success_tree:find("build", 1, true) ~= nil, true, "success receipt includes top-level node")
eq(success_tree:find("worker", 1, true), nil, "success receipt omits nested timings")
terminal.status = "killed"
terminal.nodes["worker.llm"].status = "killed"
terminal.active_at_terminal = {
  [run_projection.path_key({ "build" })] = true,
  [run_projection.path_key({ "build", "worker" })] = true,
}
local killed_tree = run_projection.format_tree(terminal, 600, true)
eq(killed_tree:find("worker", 1, true) ~= nil, true,
  "terminated receipt includes the branch active at termination")

-- Actor-to-node paths come from the same declarations the tree is built from;
-- per-node workspaces follow them.
local declared = run_projection.merge_declared({
  { path = { "stage" }, members = {} },
  { path = { "stage", "agent" }, members = {} },
}, {
  { path = { "stage", "agent" }, members = { "late.duplicate" } },
  { path = { "stage", "agent", "llm" }, members = { "agent.llm" } },
  { path = { "stage", "agent", "run-tool" }, members = { "agent.run-tool" } },
  { path = { "stage", "retry" }, members = { "agent.retry" } },
  { path = { "result" }, members = { "workflow.result" } },
})
eq(#declared, 6, "a path declared twice is kept once")
eq(#declared[2].members, 0, "the first declaration of a path wins")
local pathed = { logical_nodes = declared, nodes = {} }
eq(table.concat(run_projection.actor_path(pathed, "agent.run-tool"), "/"), "stage/agent/run-tool",
  "an actor's path is the node that lists it as a member")
eq(run_projection.actor_path(pathed, "late.duplicate"), nil, "an undeclared actor has no path")
eq(table.concat(run_projection.enclosing_path(pathed, "agent.run-tool"), "/"), "stage/agent",
  "an actor's enclosing node is the parent of its own row")
eq(table.concat(run_projection.enclosing_path(pathed, "agent.retry"), "/"), "stage",
  "the rule is the same for every kind of node")
eq(table.concat(run_projection.enclosing_path(pathed, "workflow.result"), "/"), "result",
  "a top-level row has no parent and encloses itself")
eq(run_projection.enclosing_path(pathed, "missing"), nil, "an unknown actor has no enclosing node")
eq(run_projection.path_key(run_projection.enclosing_path(pathed, "agent.llm")),
  run_projection.build_nodes({ logical_nodes = declared, nodes = {} })[1].children[1].key,
  "the enclosing path is a row the sidebar builds")
local rows = { logical_nodes = {}, nodes = { ["a.llm"] = { seq = 1 }, ["a.run-tool"] = { seq = 2 } } }
eq(table.concat(run_projection.enclosing_path(rows, "a.run-tool"), "/"), "a.run-tool",
  "without declarations each actor is its own top-level row")

print("mag_runtime_projection_test: all assertions passed")

do
  local display = require("nefor.tool_display")
  local contract = display.generic("sample")
  contract.expanded.fields = {{
    label = "text", select = { source = "args", path = "text" },
    kind = "text", max_lines = 1, max_bytes = 2,
  }}
  local before = rawget(_G, "clipped_bytes")
  local projected = assert(display.project(contract, { text = "éé" }, nil, false))
  eq(projected.arguments[1].value, "é\n…", "byte clipping still preserves whole characters")
  eq(rawget(_G, "clipped_bytes"), before, "clipping does not write a global")
end

do
  local inspector_view = require("frontend.chat.inspector_view")
  local display = require("nefor.tool_display")
  local contract = display.generic("sample")
  local args = { text = "sample text" }
  local original_project, original_tui = display.project, tui
  tui = { text = function(spec) return spec end }
  display.project = function(...)
    eq(select("#", ...), 4, "preview uses the display projection signature")
    local actual_contract, actual_args, result, is_error = ...
    eq(actual_contract, contract)
    eq(actual_args, args)
    eq(result, nil)
    eq(is_error, false)
    return { label = "Sample display", primary = "sample text" }
  end
  local widget = inspector_view.activity({ value = {
    kind = "tool_call", value = { name = "sample", arguments = args },
  } }, { runs = {}, tool_displays = { sample = contract } }, {}, true, {})
  display.project, tui = original_project, original_tui
  eq(widget.content, "▸ Sample display · sample text", "preview renders the display projection")
end

do
  -- A failed tool's concise error is clipped to 160 bytes; a two-byte
  -- character straddling that budget is dropped whole.
  local inspector_view = require("frontend.chat.inspector_view")
  local original_tui = tui
  tui = { text = function(spec) return spec end }
  local before = string.rep("e", 159)
  local widget = inspector_view.activity({ value = {
    kind = "error", value = { name = "run_tool", error = before .. "é tail" },
  } }, { runs = {} }, {}, true, {})
  tui = original_tui
  eq(widget.content, "✗ run_tool · failed · " .. before .. "…", "concise error clips at a character boundary")
end
