-- What becomes of the workflows that agents start: what MAG is asked, what the
-- agent gets and when, and who can look at them and stop them.
local T = dofile(_repo_root .. "/tests/lua/lead-workflow/harness.lua")
local json = nefor.json
local eq, has = T.eq, T.has

local function stop_by_person(run_id)
  T.say("nefor-tui", { kind = "chat.workflows.terminate_requested", scope = run_id and "one" or "all", run_id = run_id })
end

-- === Settings and tools ===

do -- a config with a mistake is told which setting is wrong
  for name, value in pairs { current_session_id = false, resolve_model_snapshot = false, decide_capability = false,
      tool_gate = "", compose_context = "x", agent_system = 1, sessions_root = "", project_build = "/cache",
      max_result_bytes = false } do
    local actor, problem = require("libs.lead-workflow").new(T.options { [name] = value })
    eq(actor, nil, name)
    eq(problem.code, "invalid_lead_workflow_config")
    has(problem.message, name)
  end
  for _, roots in ipairs { "/not/a/list", { "" }, { [1] = "/a", [3] = "/c" }, { "/a", named = "/b" } } do
    local actor, problem = require("libs.lead-workflow").new(T.options { dependency_module_roots = roots })
    eq(actor, nil)
    has(problem.message, "dependency_module_roots must be a list of non-empty strings")
  end
end

do -- the gate learns of the tools when it starts
  T.fresh()
  T.say("tool-gate", { kind = "tool-gate.hello" })
  local required = {}
  for i, spec in ipairs(T.last("tool-gate.tools.advertise").tools) do
    required[i] = spec.name .. ": " .. table.concat(spec.parameters.required or {}, ", ")
  end
  eq(table.concat(required, "\n"),
    "mag-status: \nmag-terminate: run_id\nmag-write-file: file, new_string\nmag-preview: file\nmag-apply: file")
  eq(T.ask("mag-apply", { file = "a.mag", run_id = "mag-run-1" }),
    "mag-apply: unknown argument `run_id`; accepted arguments: file, content")
end

do -- a preview shows the nodes, runs nothing, and ends with what the compiler says when it can't
  T.fresh()
  T.ask("mag-write-file", { file = "a.mag", new_string = "source" })
  local call = T.call("mag-preview", { file = "a.mag" })
  T.compiled(T.program({}, nil, { { path = { "review" }, members = {} }, { path = { "review", "reader" }, members = {} } }))
  eq(call.result().output.workflow_tree, "- review\n  - reader")
  eq(T.last("mag.execute"), nil)

  call = T.call("mag-preview", { file = "a.mag" })
  T.not_compiled("parse error at 1:1")
  eq(call.result().error, "compilation failed:\nparse error at 1:1")

  call = T.call("mag-preview", { file = "a.mag" })
  T.compiled { format = "nefor.mag", version = 3 }
  eq(call.result().error, "mag-preview: artifact must be a nefor.mag version 4 envelope")
end

-- === Starting one ===

do -- what MAG is asked to run, and for whom
  T.fresh()
  local execute = T.apply("nested/deep/graph-name.mag").execute
  eq(execute.principal, "subagent")
  eq(execute.parent_run_id, "chat-run")
  eq(execute.conversation_id, "lead.run-tool:conversation")
  eq(execute.session_id, T.session_id)
  eq(execute.invocation_label, "nested/deep/graph-name.mag")
  eq(execute.run_name, "nested-deep-graph-na", "a name of at most 20 bytes")
  T.same(execute.model_snapshot, T.MODEL)
  eq(execute.params_overlay, nil)
  eq(T.apply("плагины/граф.mag").execute.run_name, "плагины-гр", "it isn't cut inside a character")
end

do -- each agent's prompt: the config's, its own, and where its folder is when it can write MAG
  T.fresh {
    agent_system = "You are an agent.",
    compose_context = function(prompt, context)
      return prompt .. " | " .. tostring(context.workspace or context.workspace_parent or context.mag_context)
    end,
  }
  local execute = T.apply("a.mag", { program = T.program({
    { "reader.llm", "model-turn", { system = "Read.", tools = { "read_file" } } },
    { "writer.llm", "model-turn", { system = "Write.", tools = { "mag-apply" } } },
    { "plain.llm", "structured-turn", { system = " " } },
    { "tool", "stub", { system = "not an agent" } },
  }, { { "each", { { "item", "model-turn", { system = "Item.", tools = { "mag-preview" } } } } } }, { T.agent_tree("writer") }) }).execute
  local prompts = {}
  for address, params in pairs(execute.params_overlay) do prompts[address] = params.system end
  local runs = T.sessions_root .. "/" .. T.session_id .. "/mag/runs/" .. execute.run_id
  eq(prompts["actor:10:reader.llm"], "You are an agent.\n\n---\n\nRead. | false")
  eq(prompts["actor:10:writer.llm"], "You are an agent.\n\n---\n\nWrite. | " .. runs .. "/writer")
  eq(prompts["actor:9:plain.llm"], "You are an agent. | false")
  eq(prompts["actor:4:tool"], nil)
  eq(prompts["operation:4:each:template:4:item"], "You are an agent.\n\n---\n\nItem. | " .. runs)
end

do -- the model is the one in use now; without a usable one nothing starts
  local asked
  T.fresh { resolve_model_snapshot = function(selection) asked = selection; return nil, "choose a model" end }
  T.say("agentic-loop", { kind = "agentic_loop.model_in_use", provider = "provider", model = "chosen" })
  local call = T.apply("a.mag")
  eq(asked.model, "chosen")
  eq(call.result().error, "mag apply: model snapshot resolver failed: choose a model")

  T.fresh { resolve_model_snapshot = function() return { provider = "p", model = "" } end }
  call = T.apply("a.mag")
  eq(call.result().error, "mag apply: invalid model snapshot: model snapshot model must be a non-empty string")
  eq(call.execute, nil)

  local copy = require("nefor.model_snapshot").copy
  local policy = { kind = "Disabled" }
  local good = { provider = "p", model = "m", reasoning_effort = "low", provider_options = { tier = "fast" },
    compaction_policy = policy, profiles = { small = { provider = "p", model = "s", compaction_policy = policy } } }
  eq(copy(good).profiles.small.model, "s")
  for problem, change in pairs {
    ["provider must be a non-empty string"] = { provider = "" },
    ["reasoning_effort must be a non-empty string when present"] = { reasoning_effort = "" },
    ["provider_options must be a JSON object when present"] = { provider_options = { "fast" } },
    ["model snapshot has unknown field extra"] = { extra = true },
    ["profiles must be a table when present"] = { profiles = "bad" },
    ["profile names must be non-empty strings"] = { profiles = { [""] = {} } },
    ["model snapshot profile \"small\" has unknown field extra"] = { profiles = { small = { extra = true } } },
  } do
    local snapshot = {}
    for name, value in pairs(good) do snapshot[name] = value end
    for name, value in pairs(change) do snapshot[name] = value end
    local _, err = copy(snapshot)
    has(err, problem)
  end
end

-- === Quick and slow ones ===

do -- one that ends quickly is the result of the call, and the lead hears nothing more
  T.fresh()
  local call = T.apply("quick.mag")
  eq(call.result(), nil)
  T.ended(call.run_id, "completed", { result = { value = "done" }, duration_ms = 12 })
  local result = call.result()
  eq(result.completion_delivery, "sync")
  eq(result.output.status, "completed")
  eq(result.output.result.value, "done")
  eq(result.output.run_name, "quick")
  eq(result.output.duration_ms, 12)
  T.after(3)
  T.ended(call.run_id, "completed", {})
  eq(#T.all("tool.result"), 1)
  eq(T.told_lead(call.run_id), nil)
  eq(T.last("chat.graph_result.append"), nil)
end

for status, expected in pairs { failed = { "run_failed", "worker failed", "✗" }, killed = { "run_killed", "run was killed", "⊗" } } do
  T.fresh()
  local call = T.apply("quick.mag")
  T.ended(call.run_id, status, { error = "worker failed", duration_ms = 7, metadata = { kept = true } })
  local result = call.result()
  eq(result.error, ("MAG run[%s]: %s\nWorkflow:\n%s worker.llm"):format(expected[1], expected[2], expected[3]))
  eq(result.error_code, expected[1])
  eq(result.status, status)
  eq(result.terminal.metadata.kept, true)
  eq(T.told_lead(call.run_id), nil)
end

do -- a slower one gives the call a receipt, and the lead its result when it has one
  T.fresh()
  local call = T.start("slow.mag")
  local receipt = call.result()
  eq(receipt.completion_delivery, "async")
  eq(receipt.output.run_id, call.run_id)
  eq(receipt.output.workflow_tree, "(empty workflow)")
  T.clear()
  T.ended(call.run_id, "completed", { result = { text = "the answer" }, duration_ms = 432000 })
  eq(T.last("tool.result"), nil)
  has(T.told_lead(call.run_id), "the answer")
  local shown = T.last("chat.graph_result.append")
  eq(shown.status, "success")
  eq(shown.invocation_label, "slow.mag")
  eq(shown.duration_ms, 432000)
  eq(shown.output, nil, "the chat shows that it ended; the lead says what came out")
end

do -- two at once: each end belongs to its own call
  T.fresh()
  local first, second = T.apply("first.mag"), T.apply("second.mag")
  T.ended(second.run_id, "completed", { result = { value = "second" } })
  eq(first.result(), nil)
  eq(second.result().output.result.value, "second")
  T.after(3)
  eq(first.result().output.run_id, first.run_id)
end

do -- one that MAG refuses to start ends the calls that started and stopped it
  T.fresh()
  local call = T.apply("refused.mag")
  local stop = T.call("mag-terminate", { run_id = call.run_id })
  T.mag("error", { in_reply_to = call.run_id, message = "actor \"worker.llm\" is not in the graph" })
  eq(call.result().error, "MAG run[run_rejected]: actor \"worker.llm\" is not in the graph")
  eq(stop.result().error, "actor \"worker.llm\" is not in the graph")
  T.after(3)
  eq(#T.all("tool.result"), 2)
  eq(T.ask("mag-status", { run_id = call.run_id }).run.status, "rejected")
end

do -- a call that is cancelled while it compiles starts nothing; later it stops the workflow
  T.fresh()
  local message = T.call_message("mag-apply", { file = "a.mag", content = "source" })
  message.kind = "lead-workflow.tool.prepare"
  T.say("tool-gate", message)
  local request = T.compiling()
  T.cancel(message)
  T.compiled()
  T.mag("error", { in_reply_to = request.id, message = "late" })
  eq(T.last("tool.prepared"), nil)
  eq(T.last("tool.result"), nil)

  local call = T.apply("b.mag")
  T.cancel(call)
  eq(T.last("mag.interrupt_run").run_id, call.run_id)
  eq(T.last("mag.interrupt_run").terminate, true)
end

-- === What the lead reads about the end ===

do -- a failure, with how far each part got
  T.fresh()
  local tree = { { path = { "build" }, members = {} }, { path = { "build", "compile" }, members = { "compile" } },
    { path = { "build", "test" }, members = { "test" } }, { path = { "report" }, members = { "report" } } }
  local call = T.start("build.mag",
    { program = T.program({ { "compile", "stub" }, { "test", "stub" }, { "report", "stub" } }, nil, tree) })
  T.mag("nodes_declared", { run_id = call.run_id, nodes = tree })
  local function node(change, id, at_ms, reason)
    T.mag("actor_" .. change, { run_id = call.run_id, id = id, at_ms = at_ms, reason = reason })
  end
  node("busy", "compile", 1000)
  node("idle", "compile", 2500)
  node("busy", "test", 2500)
  for _, id in ipairs { "compile", "test", "report" } do node("killed", id, 3000, "run_failed") end
  T.ended(call.run_id, "failed", { error = "test failed" })
  local told = T.told_lead(call.run_id)
  has(told, "test failed")
  has(told, "\n⊗ build (2.0s active)\n  ⊗ test (0.5s active)\n⊗ report")
  eq(select(2, told:gsub("⊗ report", "")), 1, "MAG declares what the program did already")
  eq(T.last("chat.graph_result.append").error, "test failed")
end

do -- a node made while it runs, one that is stopped halfway, and one of another workflow
  T.fresh()
  local call = T.start("a.mag", { program = T.program { { "first", "stub" }, { "second", "stub" } } })
  local function node(change, id, extra)
    T.mag("actor_" .. change, { run_id = call.run_id, id = id, factory = "stub", at_ms = extra and extra.at_ms or 0, reason = extra and extra.reason })
  end
  T.mag("run_started", { run_id = call.run_id })
  node("spawned", "made.0")
  node("busy", "second", { at_ms = 1000 })
  local seen = T.ask("mag-status", { run_id = call.run_id }).run
  eq(seen.status, "running")
  eq(#seen.nodes, 3)
  eq(seen.nodes[2].status, "running")
  node("idle", "second", { at_ms = 2500 })
  node("killed", "first", { reason = "modification" })
  T.mag("actor_killed", { run_id = "another", id = "second" })
  for _, id in ipairs { "second", "made.0" } do node("killed", id, { at_ms = 60000, reason = "run_complete" }) end
  T.ended(call.run_id, "completed", { result = { text = "x" } })
  local nodes = T.last("chat.graph_result.append").nodes
  eq(nodes[1].status, "killed")
  eq(nodes[2].status, "done")
  eq(nodes[3].status, "done")
  has(T.told_lead(call.run_id), "second (1.5s active)")
end

do -- one that returned nothing says so, so that the lead doesn't make something up
  T.fresh()
  local call = T.start("a.mag")
  T.ended(call.run_id, "completed", {})
  has(T.told_lead(call.run_id), "do not infer or fabricate findings")
  eq(T.last("chat.graph_result.append").status, "success")

  call = T.start("b.mag")
  T.ended(call.run_id, "failed", {})
  has(T.told_lead(call.run_id), "mag run failed")
end

do -- a result too long to read at once is in a file, whole
  T.fresh()
  local call = T.start("long.mag")
  local long = ("S"):rep(40000)
  T.ended(call.run_id, "completed", { result = { text = long } })
  local told = T.told_lead(call.run_id)
  eq(#told <= 32 * 1024, true)
  has(told, ("S"):rep(1000))
  eq(T.read_file(told:match("Full output: ([^%]]+)%]")), long)
end

-- === Stopping ===

do -- a stop is answered when the workflow has ended, or nobody confirms it in time
  T.fresh()
  local run_id = T.start("a.mag").run_id
  local stop = T.call("mag-terminate", { run_id = run_id })
  eq(T.last("mag.kill_run").run_id, run_id)
  eq(T.ask("mag-status", { run_id = run_id }).run.status, "terminating")
  eq(stop.result(), nil)
  T.ended(run_id, "killed")
  eq(stop.result().output.canceled, true)
  eq(stop.result().output.status, "killed")
  eq(T.told_lead(run_id), nil, "the lead that stopped it knows")
  eq(T.ask("mag-terminate", { run_id = run_id }).status, "not_active")

  run_id = T.start("b.mag").run_id
  stop = T.call("mag-terminate", { run_id = run_id })
  T.after(30)
  has(stop.result().error, "timed out awaiting canonical terminal confirmation for " .. run_id)
  T.ended(run_id, "killed")
  has(T.told_lead(run_id), "run killed")

  run_id = T.start("c.mag").run_id
  stop = T.call("mag-terminate", { run_id = run_id })
  T.ended(run_id, "completed", { result = { text = "just in time" } })
  has(stop.result().error, "incompatible canonical terminal status")
  eq(T.ask("mag-terminate", { run_id = "" }), "mag-terminate: run_id must not be empty")
end

do -- Esc and /stop reach the workflows that run in the background too, but not the lead's own program
  T.fresh()
  local first, second = T.start("first.mag").run_id, T.start("second.mag").run_id
  T.say("nefor-tui", { kind = "chat.interrupt_all" })
  local interrupts = T.all("mag.interrupt_run")
  eq(#interrupts, 2)
  eq(interrupts[1].run_id, first)
  eq(interrupts[2].run_id, second)
  eq(interrupts[1].terminate, true, "else its agent would go on and answer as if nothing had happened")
  T.ended(first, "failed", { error = "interrupted by user" })
  has(T.told_lead(first), "interrupted by user")
end

do -- those a person stops show in the chat, and don't start new work for the lead
  T.fresh()
  local runs = { T.start("first.mag").run_id, T.start("second.mag").run_id }
  stop_by_person()
  eq(#T.all("mag.kill_run"), 2)
  for _, run_id in ipairs(runs) do
    T.ended(run_id, "killed")
    eq(T.last("chat.graph_result.append").run_id, run_id)
    eq(T.last("chat.graph_result.append").error, "run killed")
    eq(T.told_lead(run_id), nil)
    eq(T.last("workflow.ended").interrupt, true)
  end
end

-- === Requests ===

-- How a request ends whose workflow was stopped, by who did it and how it ended.
for _, case in ipairs {
  { by = "nobody", ended = "completed", status = "success" },
  { by = "nobody", ended = "failed", status = "error" },
  { by = "nobody", ended = "killed", status = "interrupted" },
  { by = "agent", ended = "killed", status = "success" },
  { by = "agent", ended = "failed", status = "error" },
  { by = "person", ended = "killed", status = "interrupted" },
  { by = "person, then agent", ended = "killed", status = "interrupted" },
} do
  T.fresh()
  local turn = T.lead_turn("request")
  local run_id = T.start("a.mag").run_id
  if case.by:find("person") then stop_by_person(run_id) end
  if case.by:find("agent") then T.call("mag-terminate", { run_id = run_id }) end
  T.ended(run_id, case.ended, { result = { text = "x" } })
  turn.answer("answered")
  local label = case.by .. ", " .. case.ended
  eq(#T.all("agentic_loop.request_completed"), 1, label)
  eq(T.last("agentic_loop.request_completed").status, case.status, label)
end

for _, first in ipairs { "lead", "workflow" } do -- it ends when both have
  T.fresh()
  local turn = T.lead_turn("request")
  local run_id = T.start("a.mag").run_id
  stop_by_person(run_id)
  if first == "lead" then turn.answer("a receipt is not a result") else T.ended(run_id, "killed") end
  eq(T.last("agentic_loop.request_completed"), nil)
  if first == "lead" then T.ended(run_id, "killed") else turn.answer("x") end
  eq(T.last("agentic_loop.request_completed").status, "interrupted")
end

do -- the workflow holds the request before the lead has the receipt, or the lead could end it
  T.fresh()
  T.lead_turn("request")
  T.start("a.mag")
  local place = {}
  for i, kind in ipairs(T.kinds()) do place[kind] = i end
  eq(place["workflow.started"] < place["tool.result"], true)
  eq(T.last("workflow.started").request_ids[1], "request")
end

do -- when a request fails, nothing more is done for it
  T.fresh()
  T.lead_turn("request")
  local run_id = T.start("running.mag").run_id
  local message = T.call_message("mag-apply", { file = "compiling.mag", content = "source" })
  message.kind = "lead-workflow.tool.prepare"
  T.say("tool-gate", message)
  T.clear()
  T.say("agentic-loop", { kind = "agentic_loop.request_failed", request_id = "request", error = { code = "x", message = "gone" } })
  eq(T.last("mag.interrupt_run").run_id, run_id)
  T.mag("loaded", { in_reply_to = message.id, artifact = T.READER, factory_approvals = T.approvals })
  eq(T.last("tool.prepared"), nil)
end

-- === Asking how they are doing ===

do -- the same question is answered once a minute; another one at once
  T.fresh()
  local first, second = T.start("first.mag").run_id, T.start("second.mag").run_id
  eq(#T.ask("mag-status", {}).active, 2)
  eq(T.ask("mag-status", { run_id = first }).run.run_name, "first")
  eq(T.ask("mag-status", { run_id = second }).active, true)
  has(T.ask("mag-status", {}), "mag-status blocked for all runs: you called it less than 60s ago")
  has(T.ask("mag-status", { run_id = first }), "mag-status blocked for run_id " .. first)
  T.wait(59)
  has(T.ask("mag-status", {}), "do not poll")
  T.wait(1)
  T.ended(first, "completed", { result = { text = "x" } })
  local all = T.ask("mag-status", {})
  eq(all.active[1].run_id, second)
  eq(all.recent[1].run_id, first)
  eq(all.recent[1].status, "completed")
end

do -- a workflow that isn't there: why
  T.fresh()
  eq(T.ask("mag-status", { run_id = "bad handle" }).status, "run_malformed")
  eq(T.ask("mag-status", { run_id = "mag-run-1" }).status, "run_unknown")
  eq(T.ask("mag-terminate", { run_id = "mag-run-1" }).status, "run_unknown")
  local runs = {}
  for i = 1, 65 do
    runs[i] = T.apply("a.mag").run_id
    T.ended(runs[i], "completed", {})
  end
  eq(T.ask("mag-status", { run_id = runs[1] }).status, "run_expired")
  eq(T.ask("mag-status", { run_id = runs[2] }).run.status, "completed")
  eq(#T.ask("mag-status", {}).recent, 64)
end

-- === Agents of a workflow ===

local LATER = { run_id = nil } -- the outer workflow, set by `outer`
local function outer(settings)
  T.fresh(settings)
  LATER.run_id = T.start("outer.mag", { program = T.program { { "worker.run-tool", "stub" }, { "other.run-tool", "stub" } } }).run_id
  return T.worker(LATER.run_id), T.worker(LATER.run_id, "other.run-tool")
end

do -- an agent sees and stops the workflows it started, and no others
  local worker, other = outer()
  local mine, theirs = T.start("mine.mag", { by = worker }).run_id, T.start("theirs.mag", { by = other }).run_id
  local listed = T.ask("mag-status", {}, worker).active
  eq(#listed, 1)
  eq(listed[1].run_id, mine)
  eq(T.ask("mag-status", { run_id = mine }, worker).active, true)
  eq(T.ask("mag-status", { run_id = theirs }, worker).error_code, "run_control_unauthorized")
  eq(T.ask("mag-terminate", { run_id = theirs }, worker).status, "run_control_unauthorized")
  eq(T.ask("mag-terminate", { run_id = LATER.run_id }, worker).status, "run_control_self")
  -- One with the same name, in another workflow made from the same program.
  local namesake = T.worker(T.start("again.mag").run_id)
  eq(T.ask("mag-terminate", { run_id = mine }, namesake).status, "run_control_unauthorized")
  eq(#T.ask("mag-status", {}, namesake).active, 0)
  eq(T.last("mag.kill_run"), nil)
  T.call("mag-terminate", { run_id = mine }, worker)
  eq(T.last("mag.kill_run").run_id, mine)
  eq(#T.ask("mag-status", {}).active, 4, "the lead sees all of them")

  local forged = T.call_message("mag-terminate", { run_id = mine }, worker)
  forged.invocation.capability_id = "elsewhere"
  T.say("tool-gate", forged)
  eq(T.last("tool.result").output.status, "run_control_invalid_provenance")
end

do -- it gets each result where its call was, however the workflow ended, and the lead nothing
  local worker = outer()
  local calls = {}
  for i, status in ipairs { "completed", "failed", "killed" } do
    calls[i] = T.start(status .. ".mag", { by = worker })
    if status == "killed" then T.call("mag-terminate", { run_id = calls[i].run_id }, worker) end
    for _ = 1, 2 do T.ended(calls[i].run_id, status, { result = { text = "long " .. ("S"):rep(40000) }, error = "worker failed" }) end
  end
  local replies = T.all("mag.deferred_reply")
  eq(#replies, 3)
  for i, call in ipairs(calls) do
    eq(replies[i].id, call.capability_id)
    eq(T.told_lead(call.run_id), nil)
  end
  has(replies[1].value.before, "The MAG run you submitted earlier has finished")
  eq(#replies[1].value.text, 40005)
  eq(T.read_file(replies[1].value.output_path.value), replies[1].value.text)
  eq(replies[2].value.text, "worker failed")
  eq(replies[3].value.text, "run killed")
  eq(T.last("chat.graph_result.append"), nil)

  local quick = T.apply("quick.mag", { by = worker })
  T.ended(quick.run_id, "completed", { result = { text = "x" } })
  eq(quick.result().output.status, "completed")
  eq(#T.all("mag.deferred_reply"), 3, "it doesn't get a quick one twice")
end

do -- it has ended before the result came: that is an error of the request, said once
  for _, order in ipairs { "it was gone", "MAG refused the result" } do
    outer()
    local turn = T.lead_turn("request")
    local parent = T.start("parent.mag", { program = T.program { { "worker.run-tool", "stub" } } }).run_id
    local child = T.start("child.mag", { by = T.worker(parent) })
    if order == "it was gone" then T.ended(parent, "completed", {}) end
    T.ended(child.run_id, "completed", { result = { text = "secret" } })
    local refusal = { id = child.capability_id, accepted = false }
    if order ~= "it was gone" then T.mag("deferred_reply_received", refusal) end
    T.mag("deferred_reply_received", refusal)
    eq(#T.all("mag.deferred_reply"), order == "it was gone" and 0 or 1)
    eq(#T.all("chat.error.append"), 1, order)
    eq(T.last("chat.error.append").title, "Detached result undeliverable")
    eq(json.encode(T.last("chat.error.append")):find("secret", 1, true), nil)
    eq(T.last("workflow.completion_undeliverable").error.run_id, child.run_id)
    turn.answer("x")
  end
end

for _, by in ipairs { "agent", "person" } do -- nobody misses the result when it was stopped on purpose
  local worker = outer()
  local child = T.start("child.mag", { by = worker }).run_id
  if by == "agent" then T.call("mag-terminate", { run_id = LATER.run_id }) else stop_by_person(LATER.run_id) end
  T.ended(LATER.run_id, "killed")
  T.ended(child, "completed", { result = { text = "late" } })
  eq(T.last("mag.deferred_reply"), nil)
  eq(T.last("chat.error.append"), nil)
end

-- === When something breaks ===

do -- MAG is gone: every call that waits ends, and nothing new starts
  T.fresh()
  local turn = T.lead_turn("request")
  local background = T.start("background.mag").run_id
  local finished = T.start("finished.mag").run_id
  T.ended(finished, "completed", { result = { text = "the last thing MAG said" } })
  local starting, judged = T.apply("starting.mag"), T.prepare("judged.mag")
  local compiling = T.call("mag-preview", { file = "judged.mag" })
  local stop = T.call("mag-terminate", { run_id = background })
  turn.answer("x")
  for _, reason in ipairs { "MAG process disappeared", "again" } do
    T.say("example-agent", { kind = "agentic_loop.mag_lost", message = reason })
  end
  eq(starting.result().error, "mag: authority lost: MAG process disappeared")
  eq(compiling.result().error, "mag: authority lost: MAG process disappeared")
  eq(stop.result().error, "mag-terminate: MAG authority was lost before terminal confirmation")
  local ended = T.last("agentic_loop.request_completed")
  eq(ended.error.code, "mag_authority_lost")
  eq(ended.error.outcome, "unknown")
  eq(T.run(judged).execute, nil)
  has(judged.result().error, "MAG execution authority was lost after this call was prepared; the workflow was not started")
  T.ended(background, "completed", {})
  eq(T.ask("mag-status", { run_id = finished }).run.status, "completed")
  has(T.told_lead(finished), "the last thing MAG said")
  local run = T.ask("mag-status", { run_id = background }).run
  eq(run.status, "unknown")
  eq(run.error, "MAG process disappeared")
end

do -- an answer that can't be sent, such as one with half a character, still ends the call
  T.fresh()
  T.ask("mag-write-file", { file = "a.mag", new_string = "x" })
  local call = T.call("mag-preview", { file = "a.mag" })
  local encode = json.encode
  json.encode = function(value) ---@diagnostic disable-line: duplicate-set-field
    if value.body and value.body.output then return nil, "not UTF-8" end
    return encode(value)
  end
  T.compiled()
  json.encode = encode
  eq(call.result().error_code, "output_rejected")
  eq(type(T.ask("mag-status", {}).active), "table", "the next call works")
end
