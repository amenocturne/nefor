-- Workflows on screen: the sidebar with their nodes, and the inspector that shows
-- what one of them was given, did and answered.
local T = dofile(_repo_root .. "/examples/nefor-agent/tests/chat/harness.lua")
local eq = T.eq

local AGENT = {
  { path = { "stage" }, members = {} },
  { path = { "stage", "agent" }, members = { "agent.nudges" } },
  { path = { "stage", "agent", "task" }, members = { "agent.task" } },
  { path = { "stage", "agent", "llm" }, members = { "agent.llm" } },
  { path = { "stage", "agent", "tools" }, members = { "agent.tools" } },
  { path = { "result" }, members = { "result" } },
}

-- A chat with the workflow `run`, whose nodes and actors these are.
local function with_run(nodes, actors)
  local chat = T.open()
  chat.mag("run_started", { run_id = "run", run_name = "review", principal = "subagent" })
  chat.mag("nodes_declared", { run_id = "run", nodes = nodes or {} })
  for _, id in ipairs(actors) do
    local name = id:match("[^.]+$")
    chat.mag("actor_spawned", { run_id = "run", id = id, factory = name })
    chat.mag("actor_ready", { run_id = "run", id = id })
  end
  return chat, {
    busy = function(id) chat.mag("actor_busy", { run_id = "run", id = id }) end,
    idle = function(id) chat.mag("actor_idle", { run_id = "run", id = id }) end,
    killed = function(id, reason) chat.mag("actor_killed", { run_id = "run", id = id, reason = reason }) end,
  }
end

local function completes(chat, run_id) chat.mag("run_complete", { run_id = run_id or "run" }) end

-- Shows the workflow in the inspector: this row of the sidebar, the first is the
-- workflow itself.
local function inspect(chat, row)
  if chat.state.focus ~= "sidebar" then chat.press("tab") end
  chat.press("home")
  for _ = 2, row do chat.press("down") end
  chat.press("space")
end

-- === The sidebar ===

do -- a node's time is the time it worked, and it ends when it stops working
  local chat, actor = with_run(AGENT, { "agent.llm", "agent.tools", "result" })
  eq(chat.sidebar(), { "MAG 00s review (0/2)", "○ 00s stage", "○ 00s result" })
  chat.wait(5000)
  actor.busy("agent.llm")
  chat.wait(1000)
  actor.busy("agent.tools")
  chat.wait(1000)
  actor.idle("agent.llm")
  chat.wait(1000)
  eq(chat.sidebar(), { "MAG 08s review (0/2)", "● 03s stage", "○ 00s result" })
  actor.idle("agent.tools")
  chat.wait(5000)
  eq({ chat.sidebar()[2], chat.ticks() }, { "✓ 03s stage", true })
  actor.busy("agent.llm")
  eq(chat.sidebar()[2], "● 03s stage")
  chat.wait(1000)
  completes(chat)
  actor.killed("agent.llm", "run_complete")
  eq(chat.sidebar(), { "MAG 14s review (2/2)", "✓ 04s stage", "✓ 00s result" })
  chat.wait(2000)
  eq(#chat.sidebar(), 3, "it stays for a moment")
  chat.wait(1)
  eq(chat.sidebar(), { "Space: inspect last completed run" })
  eq(chat.ticks(), false, "nothing on screen changes any more")
end

do -- the workflows of a session that is opened again: how they ended is all there is
  local chat = T.reopen {}
  chat.hears { kind = "frontend.saved_runs", runs = { { run_id = "old", run_name = "review", status = "success", nodes = {
    { path = { "stage" }, status = "done", display_count = 1 }, { path = { "stage", "agents" }, status = "done", display_count = 256 } } } } }
  chat.press("tab", "down", "enter")
  eq(chat.sidebar(), { "MAG 00s review (1/1)", "✓ 00s stage", "  ✓ 00s agents (256)" })
end

do -- Enter unfolds a node
  local chat = with_run(AGENT, { "agent.llm", "agent.tools", "result" })
  chat.press("tab", "down", "enter")
  eq(chat.sidebar(), { "MAG 00s review (0/2)", "○ 00s stage", "  ○ 00s agent (3)", "○ 00s result" })
  chat.press("enter")
  eq(#chat.sidebar(), 3)
end

do -- when MAG names no nodes, each actor is one
  local chat = with_run(nil, { "b.llm", "a.run-tool" })
  eq(chat.sidebar(), { "MAG 00s review (0/2)", "○ 00s b.llm", "○ 00s a.run-tool" })
end

for _, reason in ipairs { "killed", "run_failed" } do
  local chat, actor = with_run({ { path = { "a" }, members = { "a" } }, { path = { "b" }, members = { "b" } } }, { "a", "b" })
  actor.busy("a")
  actor.killed("a", reason)
  eq(chat.sidebar()[2], "⊗ 00s a", reason)
  chat.wait(3000)
  eq(#chat.sidebar(), 1, "a node ends only with its workflow")
end

do -- a failed one: what didn't run failed with it
  local chat, actor = with_run({ { path = { "a" }, members = { "a" } }, { path = { "b" }, members = { "b" } } }, { "a", "b" })
  actor.busy("a")
  actor.idle("a")
  chat.mag("run_failed", { run_id = "run", from = "b", failure = "actor", error = "boom" })
  eq(chat.sidebar(), { "MAG 00s review (2/2)", "⊗ 00s a", "⊗ 00s b" })
end

do -- a node with others in it: how it is doing follows from them
  local build = require("nefor.mag_run_projection").build_nodes
  local function status(nodes, actors)
    local records = {}
    for id, now in pairs(actors) do records[id] = { status = now, started_at_ms = now ~= "pending" and 1 or nil } end
    return build({ logical_nodes = nodes, nodes = records })[1].status
  end
  for _, case in ipairs {
    { "done", "pending", "pending" }, { "failed", "working", "running" }, { "done", "idle", "done" },
    { "done", "killed", "killed" }, { "done", "failed", "failed" }, { "failed", "killed", "failed" },
  } do
    eq(status({ { path = { "root" }, members = {} }, { path = { "root", "one" }, members = { "one" } },
      { path = { "root", "two" }, members = { "two" } } }, { one = case[1], two = case[2] }), case[3], case[1] .. " and " .. case[2])
  end
  eq(status({ { path = { "agent" }, members = { "llm", "retry" } } }, { llm = "idle", retry = "pending" }), "done",
    "a part that was never needed doesn't keep it open")
end

do -- an agent whose answer waits for its own workflow isn't done
  local chat, actor = with_run(AGENT, { "agent.nudges", "agent.tools" })
  local function hears(firing_id, gives)
    actor.busy("agent.nudges")
    chat.mag("firing", { run_id = "run", id = "agent.nudges", firing_id = firing_id, arrivals = {} })
    actor.idle("agent.nudges")
    if not gives then return end
    chat.mag("arrival", { run_id = "run", arrival_id = firing_id, from = "agent.nudges", wire = "nefor.nudges." .. gives, value = {} })
  end
  hears("task", "Out")
  chat.wait(1)
  chat.mag("run_started", { run_id = "inner", run_name = "checks", principal = "subagent" })
  chat.hears { kind = "tool-gate.tool.invoke", id = "apply", name = "mag-apply", args = {},
    invocation = { run_id = "run", actor_id = "agent.tools" } }
  chat.hears { kind = "tool.result", id = "apply", output = { status = "executing", run_id = "inner" } }
  hears("provisional answer")
  eq({ chat.sidebar()[1], chat.sidebar()[2] }, { "MAG 00s review (0/2)", "○ waits stage" })
  inspect(chat, 2)
  chat.shows("waits for checks")
  chat.press("escape", "enter")
  eq(chat.sidebar()[3], "  ○ waits agent (3)")
  completes(chat, "inner")
  hears("answer", "Final")
  eq(chat.sidebar()[3], "  ✓ 00s agent (3)")
end

do -- the lead's own program is there for the whole session
  local chat = T.open()
  local lead = chat.lead()
  chat.mag("run_started", { run_id = "lead", run_name = "lead", principal = "lead" })
  chat.wait(1000)
  eq({ chat.sidebar(), chat.ticks() }, { { "○ idle lead (0/0)" }, false })
  lead.add("turn_started", { turn_id = "turn", run_id = "lead" })
  eq(chat.sidebar(), { "● 01s lead (0/0)" })
end

do -- how a time is written, in three columns and in full
  local format = require("frontend.chat.chat_format")
  local MINUTE, HOUR, DAY = 60000, 3600000, 86400000
  for _, case in ipairs { { 999, "00s", "0s" }, { 42000, "42s", "42s" }, { 99000, "99s", "01m 39s" }, { 7 * MINUTE + 12000, "07m", "07m 12s" },
      { 99 * MINUTE, "99m", "01h 39m 00s" }, { 100 * MINUTE, "01h", "01h 40m 00s" }, { DAY + 3 * HOUR + 10 * MINUTE + 15000, "27h", "01d 03h 10m 15s" },
      { 100 * HOUR, "04d", "04d 04h 00m 00s" }, { 1000 * DAY, "99d", "1000d 00h 00m 00s" } } do
    eq({ format.short_duration_ms(case[1]), format.format_wall_clock_duration_ms(case[1]) }, { case[2], case[3] })
  end
end

-- === The inspector ===

local function arrives(chat, from, wire, value, fields)
  local body = { run_id = "run", arrival_id = from .. wire, from = from, wire = wire, value = value }
  for key, field in pairs(fields or {}) do body[key] = field end
  chat.mag("arrival", body)
end

local function asks(chat, prompt)
  arrives(chat, "agent.task", "nefor.task.Out", { kind = "nefor.task.Out", value = prompt })
end

do -- an agent: what it was asked, what it does, and its answer, or why there is none
  for _, answered in ipairs { true, false } do
    local chat = with_run(AGENT, { "agent.task", "agent.nudges" })
    chat.mag("actor_spawned", { run_id = "run", id = "agent.llm", factory = "llm",
      spec = { params = { system = "rules\n\n---\n\nmore rules" } } })
    chat.press("tab", "down", "enter")
    inspect(chat, 3)
    chat.shows("node · stage / agent")
    chat.shows("Initial assignment\nNot observed.")
    asks(chat, "Review the change.")
    chat.shows("Initial assignment\nReview the change.")
    if answered then
      arrives(chat, "agent.nudges", "nefor.nudges.Final", { value = "Looks good." }, { semantic_type = { name = "FinalAnswer" } })
    end
    chat.mag("run_failed", { run_id = "run", from = "agent.llm", failure = "actor", error = "provider disconnected" })
    chat.shows(answered and "Result\nLooks good." or "Result\nprovider disconnected")
    chat.press("ctrl_o")
    chat.shows(answered and "Semantic type: FinalAnswer" or "Actor: agent.llm")
  end
end

do -- one whose answer is a value: what was found in its file, and not what it said at the end
  local chat = with_run(AGENT, { "agent.task", "agent.llm", "agent.nudges", "agent.check" })
  asks(chat, "Find the line.")
  arrives(chat, "agent.nudges", "nefor.nudges.Final", { value = "It is in the file." })
  arrives(chat, "agent.check", "nefor.check.Out", { value = { constructor = "Left", value = "It isn't JSON" } })
  inspect(chat, 2)
  chat.shows("Initial assignment\nFind the line.")
  assert(not chat.screen():find("Result", 1, true))
  arrives(chat, "agent.check", "nefor.check.Out", { value = { constructor = "Right", value = { file = "main.rs", line = 3 } } })
  chat.shows("Result\n{\n  file: main.rs,\n  line: 3\n}")
end

do -- a command: what it was started with and what it prints, in order; and a node that only holds a value
  local chat, actor = with_run({ { path = { "tests" }, members = { "tests" } } }, {})
  chat.mag("actor_spawned", { run_id = "run", id = "tests", factory = "shell-script", spec = { params = { script = "just test" } } })
  chat.mag("actor_spawned", { run_id = "run", id = "task", factory = "source", spec = { params = { value = { prompt = "Do this." } } } })
  actor.busy("tests")
  chat.hears { kind = "tool-gate.tool.invoke", id = "exec", name = "process", args = {}, invocation = { run_id = "run", actor_id = "tests" } }
  for _, piece in ipairs { { "stdout", "one " }, { "stdout", "two" }, { "stderr", "careful" }, { "stdout", "three" } } do
    chat.hears { kind = "tool.stream", id = "exec", stream = piece[1], text = piece[2] }
  end
  inspect(chat, 2)
  chat.shows("script\njust test")
  chat.shows("one two\ncareful\nthree")
  completes(chat)
  actor.killed("tests", "run_complete")
  chat.wait(3000)
  chat.press("escape")
  chat.press("space")
  chat.shows("run review · completed preview")
  chat.shows("Content\nDo this.")
  chat.shows("shell-script · done")
end

do -- what an agent thinks, its lines under each other, and answers
  local chat = with_run(AGENT, { "agent.task", "agent.llm" })
  chat.hears { kind = "conversation.provider.invoke", request_id = "one", invocation = { run_id = "run", actor_id = "agent.llm" } }
  chat.hears { kind = "conversation.provider.event", request_id = "one", event = "reasoning_delta", text = "first\nsecond" }
  chat.hears { kind = "conversation.provider.event", request_id = "one", event = "text_delta", text = "done" }
  inspect(chat, 2)
  chat.shows("▸ reasoning\nassistant\ndone")
  chat.press("ctrl_o")
  chat.shows("▼ reasoning\n  first\n  second\nassistant\ndone")
  chat.shows("Ctrl+O")
end

do -- an agent's conversation is compacted
  local nodes = { { path = { "stage" }, members = { "agent.task" } },
    { path = { "stage", "compact" }, members = { "agent.compact" } }, { path = { "stage", "llm" }, members = { "agent.llm" } } }
  local chat = with_run(nodes, { "agent.task", "agent.compact", "agent.llm" })
  local function compacts(id, ended)
    chat.hears { kind = "conversation.provider.compact", request_id = id, invocation = { run_id = "run", actor_id = "agent.compact" } }
    ended.kind, ended.request_id = "conversation.provider.event", id
    chat.hears(ended)
  end
  -- Why a model gave no answer is shown with what comes of it.
  chat.hears { kind = "conversation.provider.invoke", request_id = "one", invocation = { run_id = "run", actor_id = "agent.llm" } }
  chat.hears { kind = "conversation.provider.event", request_id = "one", event = "failed", error = { message = "overloaded" } }
  compacts("two", { event = "failed", error = { message = "no such model" } })
  compacts("three", { event = "compacted" })
  inspect(chat, 2)
  chat.shows("· agent.compact\nCompacting the conversation…\nThe conversation was not compacted: no such model\n"
    .. "Compacting the conversation…\nThe conversation was compacted.")
  assert(not chat.screen():find("overloaded", 1, true))
end

do -- the tools of an agent: the calls of its last answer, each with its result
  local chat, actor = with_run({ { path = { "tools" }, members = { "tools" } } }, {})
  chat.mag("actor_spawned", { run_id = "run", id = "tools", factory = "nefor.factory.run-tool" })
  inspect(chat, 2)
  chat.shows("No tools run")
  actor.busy("tools")
  local function call(id, name)
    chat.hears { kind = "tool-gate.tool.invoke", id = id, name = name, args = { path = id }, invocation = { run_id = "run", actor_id = "tools" } }
  end
  local function result(id, output, error)
    chat.hears { kind = "tool.result", id = id, output = output, error = error }
  end
  chat.mag("firing", { run_id = "run", id = "tools", firing_id = "first", arrivals = {} })
  call("old", "read_file")
  chat.mag("firing", { run_id = "run", id = "tools", firing_id = "second", arrivals = {} })
  call("one", "read_file")
  call("two", "process")
  result("two", nil, "no such command")
  result("old", "late")
  result("one", "text")
  chat.shows("▼ read_file · one\n{\n  path: one\n}\n✓ read_file · one\ntext\n▼ process · two\n{\n  path: two\n}\n✗ process · two\nno such command")
  assert(not chat.screen():find("late", 1, true))
end

do -- a result that a model read: its text is that of the conversation
  local chat = with_run({ { path = { "tools" }, members = { "tools" } } }, { "tools" })
  local agent = chat.conversation("agent")
  agent.add("message_started", { message_id = "calls", role = "assistant" })
  agent.call("calls", "one")
  agent.call("calls", "two")
  agent.add("message_completed", { message_id = "calls" })
  -- Runs a call of the model, whose results all say this on the bus.
  local function runs(firing_id, calls)
    local batch = {}
    for index, id in ipairs(calls) do
      batch[index] = { id = id, name = "read_file", caller = { constructor = "Model", value = { conversation_id = "agent" } } }
    end
    arrives(chat, "tools", "generic-tool.ToolCalls", { value = { calls = batch } }, { arrival_id = firing_id })
    chat.mag("firing", { run_id = "run", id = "tools", firing_id = firing_id, arrivals = { { arrival_id = firing_id } } })
    for index, id in ipairs(calls) do
      chat.hears { kind = "tool-gate.tool.invoke", id = "cap " .. id, name = "read_file", args = {},
        invocation = { run_id = "run", actor_id = "tools", tool_slot = { firing_id = firing_id, index = index } } }
      chat.hears { kind = "tool.result", id = "cap " .. id, output = "uncut output" }
    end
  end
  local function records(id, fields)
    agent.add("message_started", { message_id = "result " .. id, role = "tool", tool_call_id = id })
    fields.exchange_id = "x:" .. id
    agent.add("tool_result_recorded", fields)
    agent.add("message_completed", { message_id = "result " .. id })
  end
  local path = nefor.fs.data_root() .. "/output.txt"
  assert(io.open(path, "wb")):close()
  inspect(chat, 2)
  runs("first", { "one", "two", "three" })
  chat.shows("read_file · one\nModel-facing tool result unavailable: tool_result_not_settled")
  chat.shows("read_file · three\nModel-facing tool result unavailable: tool_call_not_found")
  records("one", { result = "what the model read", full_tool_output_path = path })
  chat.shows("read_file · one\nwhat the model read")
  chat.shows("read_file · two\nModel-facing tool result unavailable: tool_result_not_settled")
  records("two", { result = { type = "media", media_type = "image/png", data = "YQ==" } })
  chat.shows("read_file · two\nModel-facing tool result unavailable: unsupported_tool_result_text")
  assert(not chat.screen():find("uncut output", 1, true))
  assert(not chat.screen():find("Full tool output unavailable", 1, true))
  assert(os.remove(path))
  chat.shows("what the model read\nFull tool output unavailable")
  chat.mag("diagnostic", { run_id = "run", from = "tools", diagnostic = { kind = "unused_tool_results", firing_id = "first",
    reason = "feedback_rejected", slots = { { id = "one", index = 1, status = "ok" } } } })
  chat.shows("read_file · one\nNot sent to the model (ok): feedback_rejected")
end

do -- a call that a program made and no model
  local chat = with_run({ { path = { "tools" }, members = { "tools" } } }, { "tools" })
  arrives(chat, "tools", "generic-tool.ToolCalls",
    { value = { calls = { { id = "one", name = "read_file", caller = { constructor = "Program" } } } } }, { arrival_id = "first" })
  chat.mag("firing", { run_id = "run", id = "tools", firing_id = "first", arrivals = { { arrival_id = "first" } } })
  chat.hears { kind = "tool-gate.tool.invoke", id = "cap", name = "read_file", args = {},
    invocation = { run_id = "run", actor_id = "tools", tool_slot = { firing_id = "first", index = 1 } } }
  chat.hears { kind = "tool.result", id = "cap", output = "text" }
  inspect(chat, 2)
  chat.shows("Called by the workflow itself, not by a model.")
end

do -- a whole workflow: calls in one line each, and an error cut between two characters
  local chat = with_run(nil, { "worker" })
  local display = require("nefor.tool_display").generic("Read")
  display.compact.primary = { label = "path", select = { source = "args", path = "path" }, kind = "path" }
  display.expanded.fields = { { label = "text", select = { source = "args", path = "text" }, kind = "text", max_lines = 1, max_bytes = 2 } }
  chat.hears { kind = "tool.register", tools = { { name = "read_file", display = display } } }
  inspect(chat, 1)
  chat.shows("1 members · worker=idle")
  chat.hears { kind = "tool-gate.tool.invoke", id = "one", name = "read_file", args = { path = "a.lua", text = "éé" },
    invocation = { run_id = "run", actor_id = "worker" } }
  chat.hears { kind = "tool.result", id = "one", error = ("e"):rep(159) .. "é tail" }
  chat.shows("▸ Read · a.lua · text: é\n…")
  chat.shows("✗ read_file · failed · " .. ("e"):rep(159) .. "…")
end

do -- only the last workflow that ended can still be looked at; an open inspector says so
  local chat = with_run(nil, { "worker" })
  inspect(chat, 1)
  completes(chat)
  chat.mag("run_started", { run_id = "second", run_name = "second", principal = "subagent" })
  chat.wait(10)
  completes(chat, "second")
  chat.wait(3000)
  chat.shows("No observed activity yet.")
  chat.press("escape", "space")
  chat.shows("run second")
end
