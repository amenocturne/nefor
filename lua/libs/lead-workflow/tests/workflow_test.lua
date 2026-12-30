-- What becomes of the workflows that agents start: what MAG is asked, what the
-- agent gets and when, and who can look at them and stop them.
local T = dofile(_repo_root .. "/lua/libs/lead-workflow/tests/harness.lua")
local json = nefor.json
local eq, has = T.eq, T.has

local function stop_by_person(run_id)
  T.say("nefor-tui", { kind = "chat.workflows.terminate_requested", scope = run_id and "one" or "all", run_id = run_id })
end

-- === Settings and tools ===

do -- a config with a mistake is told which setting is wrong
  for name, value in pairs { current_session_id = false, resolve_model_snapshot = false, decide_capability = false,
      tool_gate = "", sessions_root = "", project_build = "/cache",
      max_result_bytes = false } do
    local actor, problem = require("libs.lead-workflow").new(T.options { [name] = value })
    eq(actor, nil, name)
    assert(problem)
    eq(problem.code, "invalid_lead_workflow_config")
    has(problem.message, name)
  end
  for _, roots in ipairs { "/not/a/list", { "" }, { [1] = "/a", [3] = "/c" }, { "/a", named = "/b" } } do
    local actor, problem = require("libs.lead-workflow").new(T.options { dependency_module_roots = roots })
    eq(actor, nil)
    assert(problem)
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
    "mag-status: \nmag-terminate: run_id\nmag-write-file: file, new_string\nmag-inspect: query, target\nmag-preview: file\nmag-apply: file")
  eq(T.ask("mag-apply", { file = "a.mag", run_id = "mag-run-1" }),
    "mag-apply: unknown argument `run_id`; accepted arguments: file, content")
end

do -- a preview shows the nodes, runs nothing, and ends with what the compiler says when it can't
  T.fresh()
  T.ask("mag-write-file", { file = "a.mag", new_string = "source" })
  local call = T.call("mag-preview", { file = "a.mag" })
  local program = T.program({}, { { path = { "review" }, members = {} }, { path = { "review", "reader" }, members = {} } })
  T.compiled(program)
  eq(call.result().output.workflow_tree, "- review\n  - reader")
  eq(call.result().output.workflow_preview, nil)
  eq(T.last("mag.execute"), nil)

  call = T.call("mag-preview", { file = "a.mag" })
  T.compiled(program, nil, { "start → review", "review → result" })
  eq(call.result().output.workflow_tree, "- review\n  - reader")
  eq(call.result().output.workflow_preview, "start → review\nreview → result")
  eq(T.last("mag.execute"), nil)

  call = T.call("mag-preview", { file = "a.mag" })
  T.not_compiled("parse error at 1:1")
  eq(call.result().error, "compilation failed:\nparse error at 1:1")

  call = T.call("mag-preview", { file = "a.mag" })
  T.compiled { format = "nefor.mag", version = 3 }
  eq(call.result().error, "mag-preview: artifact must be a nefor.mag version 6 envelope")
end

-- === Starting one ===

do -- what MAG is asked to run, and for whom
  T.fresh()
  local execute = T.apply("nested/deep/graph-name.mag").execute
  eq(execute.principal, "subagent")
  eq(execute.parent_run_id, "lead")
  eq(execute.conversation_id, "lead.tools:conversation")
  eq(execute.session_id, T.session_id)
  eq(execute.invocation_label, "nested/deep/graph-name.mag")
  eq(execute.run_name, "nested-deep-graph-name")
  T.same(execute.model_snapshot, T.MODELS)
end

do -- the model is the one in use now; without a usable one nothing starts
  local asked
  T.fresh { resolve_model_snapshot = function(selection) asked = selection; return nil, "choose a model" end }
  T.say("mag-user", { kind = "lead.model_in_use", provider = "provider", model = "chosen" })
  local call = T.apply("a.mag")
  eq(asked.model, "chosen")
  eq(call.result().error, "mag apply: model snapshot resolver failed: choose a model")

  T.fresh { resolve_model_snapshot = function() return { profiles = { current = { provider = "p", model = "" } } } end }
  call = T.apply("a.mag")
  eq(call.result().error, 'mag apply: invalid model snapshot: model snapshot profile "current" model must be a non-empty string')
  eq(call.execute, nil)

  local copy = require("nefor.model_snapshot").copy
  local function small(model) return { profiles = { small = model } } end
  local good = small { provider = "p", model = "s", reasoning_effort = "low", provider_options = { tier = "fast" } }
  local kept = assert(copy(good))
  T.same(kept, good)
  good.profiles.small.provider_options.tier = "slow"
  eq(kept.profiles.small.provider_options.tier, "fast")
  for problem, wrong in pairs {
    ["provider must be a non-empty string"] = small { provider = "" },
    ["reasoning_effort must be a non-empty string when present"] = small { provider = "p", model = "s", reasoning_effort = "" },
    ["provider_options must be a JSON object when present"] = small { provider = "p", model = "s", provider_options = { "fast" } },
    ["model snapshot has unknown field provider"] = { provider = "p", profiles = {} },
    ["profiles must be a table"] = { profiles = "bad" },
    ["profile names must be non-empty strings"] = { profiles = { [""] = {} } },
    ["model snapshot profile \"small\" has unknown field extra"] = small { extra = true },
  } do
    local _, err = copy(wrong)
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
  eq(T.told(call.run_id), nil)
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
  eq(T.told(call.run_id), nil)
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
  has(T.told(call.run_id), "the answer")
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

do -- a withdrawn launch starts nothing. Losing the caller altogether interrupts its workflow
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

do -- the lead stopped its turn between dispatch and the receipt
  T.fresh()
  local first, second = T.apply("first.mag"), T.apply("second.mag")
  local function stop_waiting()
    T.say("tool-gate", { kind = "lead-workflow.tool.receipt_requested", id = first.id })
  end
  stop_waiting()
  eq(first.result().completion_delivery, "async")
  eq(first.result().output.run_id, first.run_id)
  eq(second.result(), nil)
  T.ended(second.run_id, "completed", { result = { text = "quick" } })
  T.say("tool-gate", { kind = "lead-workflow.tool.receipt_requested", id = second.id })
  eq(second.result().completion_delivery, "sync")
  stop_waiting()
  T.after(3)
  eq(T.last("mag.interrupt_run"), nil)
  T.ended(first.run_id, "completed", { result = { text = "still here" } })
  has(T.told(first.run_id), "still here")
  eq(#T.all("mag.deferred_reply"), 1)
  eq(#T.all("tool.result"), 2)
end

-- === What the lead reads about the end ===

do -- The planner and each of its workers can succeed or fail independently.
  local failure = { kind = "adt", name = "nefor.contracts.AgentError", arguments = {},
    constructors = { { name = "AnswerDoesNotFit", payload = { kind = "primitive", name = "String" } } } }
  local function answer(item)
    return { kind = "adt", name = "core.types.Result", arguments = { failure, item },
      constructors = { { name = "Error", payload = failure }, { name = "Ok", payload = item } } }
  end
  local regression = { kind = "named", name = "<program>.Regression", arguments = {}, body = {
    kind = "record", fields = { { name = "semantic_type", type = { kind = "primitive", name = "String" } } },
  } }
  local worker = answer(regression)
  local results = { kind = "named", name = "nefor.dynamic.DynamicList", arguments = { worker }, body = {
    kind = "record", fields = { { name = "items", type = { kind = "list", item = worker } } },
  } }
  local value = { constructor = "Ok", value = { items = {
    { constructor = "Ok", value = { semantic_type = "user data" } },
    { constructor = "Error", value = { constructor = "AnswerDoesNotFit", value = "missing test" } },
  } } }
  local raw = { kind = "out", value = value, semantic_type = answer(results),
    semantic_type_id = "type-id", constructor_id = "constructor-id", arrival_id = "arrival:42" }
  local expected = { type = "Result<AgentError, DynamicList<Result<AgentError, Regression>>>", value = value }
  local before = json.decode(assert(json.encode(raw)))
  local view = require("nefor.mag_result_text").for_agent(raw)
  T.same(view, expected)
  T.same(raw, before)

  T.fresh { max_result_bytes = 512 }
  local quick = T.apply("quick.mag")
  T.ended(quick.run_id, "completed", { result = raw })
  local output = quick.result().output
  T.same(output.result, expected)
  eq(output.run_id, quick.run_id)
  eq(output.workflow_tree, "✓ worker.llm")
  local slow = T.start("slow.mag")
  T.ended(slow.run_id, "completed", { result = raw })
  local _, told = T.told(slow.run_id)
  T.same(json.decode(told.text), expected)
  eq(told.output_path.present, false)

  T.fresh { max_result_bytes = 64 }
  local large = T.start("large.mag")
  T.ended(large.run_id, "completed", { result = raw })
  local _, saved = T.told(large.run_id)
  eq(T.read_file(saved.output_path.value), saved.text)
  T.same(json.decode(saved.text), expected)
end

do -- A false value is an answer. Unit comes with no value.
  local function returned(semantic, value)
    T.fresh()
    local call = T.start("result.mag")
    T.ended(call.run_id, "completed", { result = { semantic_type = semantic, value = value } })
    local _, told = T.told(call.run_id)
    return told.text
  end
  T.same(json.decode(returned({ kind = "primitive", name = "Bool" }, false)), { type = "Bool", value = false })
  T.same(json.decode(returned({ kind = "primitive", name = "Unit" })), { type = "Unit" })
  eq(returned({ kind = "named", name = "nefor.contracts.TextAnswer" }, "plain answer"), "plain answer")
  local shape = { kind = "product", items = {
    { kind = "set", item = { kind = "named", name = "a.Item" } },
    { kind = "map", key = { kind = "primitive", name = "Int" },
      value = { kind = "list", item = { kind = "named", name = "b.Item" } } },
  } }
  eq(json.decode(returned(shape, { {}, {} })).type, "(Set<a.Item>, Map<Int, List<b.Item>>)")
end

do -- a failure, with how far each part got
  T.fresh()
  local tree = { { path = { "build" }, members = {} }, { path = { "build", "compile" }, members = { "compile" } },
    { path = { "build", "test" }, members = { "test" } }, { path = { "report" }, members = { "report" } } }
  local program = T.program({ { "compile", "stub" }, { "test", "stub" }, { "report", "stub" } }, tree)
  local call = T.start("build.mag", { program = program, preview = { "build → report" } })
  T.same(call.execute.artifact, program)
  eq(call.result().output.workflow_tree, "- build\n  - compile\n  - test\n- report")
  eq(call.result().output.workflow_preview, nil)
  local function node(change, id, at_ms, reason)
    T.mag("actor_" .. change, { run_id = call.run_id, id = id, at_ms = at_ms, reason = reason })
  end
  node("busy", "compile", 1000)
  node("idle", "compile", 2500)
  node("busy", "test", 2500)
  for _, id in ipairs { "compile", "test", "report" } do node("killed", id, 3000, "run_failed") end
  T.ended(call.run_id, "failed", { error = "test failed" })
  local told = T.told(call.run_id)
  has(told, "test failed")
  has(told, "\n⊗ build (2.0s active)\n  ⊗ test (0.5s active)\n⊗ report")
  eq(T.last("chat.graph_result.append").error, "test failed")
end

do -- what mag-status says of the nodes while they work, and one of another workflow changes nothing
  T.fresh()
  local call = T.start("a.mag", { program = T.program { { "first", "stub" }, { "second", "stub" } } })
  local function node(change, id, extra)
    T.mag("actor_" .. change, { run_id = call.run_id, id = id, at_ms = extra and extra.at_ms or 0, reason = extra and extra.reason })
  end
  T.mag("run_started", { run_id = call.run_id })
  node("busy", "second", { at_ms = 1000 })
  local seen = T.ask("mag-status", { run_id = call.run_id }).run
  eq(seen.status, "running")
  eq(#seen.nodes, 2)
  eq(seen.nodes[2].status, "running")
  node("idle", "second", { at_ms = 2500 })
  T.mag("actor_killed", { run_id = "another", id = "second" })
  for _, id in ipairs { "first", "second" } do node("killed", id, { at_ms = 60000, reason = "run_complete" }) end
  T.ended(call.run_id, "completed", { result = { text = "x" } })
  local nodes = T.last("chat.graph_result.append").nodes
  eq(nodes[1].status, "done")
  eq(nodes[2].status, "done")
  has(T.told(call.run_id), "second (1.5s active)")
end

do -- one that returned nothing says so, so that the lead doesn't make something up
  T.fresh()
  local call = T.start("a.mag")
  T.ended(call.run_id, "completed", {})
  has(T.told(call.run_id), "do not infer or fabricate findings")
  eq(T.last("chat.graph_result.append").status, "success")

  call = T.start("b.mag")
  T.ended(call.run_id, "failed", {})
  has(T.told(call.run_id), "mag run failed")
end

do -- a result too long to read at once is in a file too. How much of it the model reads, its node decides
  T.fresh()
  local call = T.start("long.mag")
  local long = ("S"):rep(40000)
  T.ended(call.run_id, "completed", { result = { text = long } })
  local _, told = T.told(call.run_id)
  eq(told.text, long)
  eq(T.read_file(told.output_path.value), long)
end

-- === Stopping ===

do -- a stop is answered when the workflow has ended
  T.fresh()
  local run_id = T.start("a.mag").run_id
  local stop = T.call("mag-terminate", { run_id = run_id })
  eq(T.last("mag.kill_run").run_id, run_id)
  eq(T.ask("mag-status", { run_id = run_id }).run.status, "terminating")
  eq(stop.result(), nil)
  T.ended(run_id, "killed")
  eq(stop.result().output.canceled, true)
  eq(stop.result().output.status, "killed")
  -- The lead counts the workflows that it still hears of, so it is told of this one too, before
  -- its call has a result.
  eq(T.told(run_id), "The workflow a was stopped with mag-terminate.")
  local place = {}
  for i, kind in ipairs(T.kinds()) do place[kind] = i end
  eq(place["mag.deferred_reply"] < place["tool.result"], true)
  eq(T.ask("mag-terminate", { run_id = run_id }).status, "not_active")

  run_id = T.start("c.mag").run_id
  stop = T.call("mag-terminate", { run_id = run_id })
  T.ended(run_id, "completed", { result = { text = "just in time" } })
  has(stop.result().error, "incompatible canonical terminal status")
  eq(T.ask("mag-terminate", { run_id = "" }), "mag-terminate: run_id must not be empty")
end

do -- when nefor ends, every workflow ends. The lead's own graph is not one of them
  T.fresh()
  local first, second = T.start("first.mag").run_id, T.start("second.mag").run_id
  T.say("nefor-tui", { kind = "chat.interrupt_all" })
  local interrupts = T.all("mag.interrupt_run")
  eq(#interrupts, 2)
  eq(interrupts[1].run_id, first)
  eq(interrupts[2].run_id, second)
  eq(interrupts[1].terminate, true, "else its agent would go on and answer as if nothing had happened")
  T.ended(first, "failed", { error = "interrupted by user" })
  has(T.told(first), "interrupted by user")
end

do -- those that the user stops show in the chat, and the lead hears who did that
  T.fresh()
  local runs = { T.start("first.mag").run_id, T.start("second.mag").run_id }
  stop_by_person()
  eq(#T.all("mag.kill_run"), 2)
  for _, run_id in ipairs(runs) do
    T.ended(run_id, "killed")
    eq(T.last("chat.graph_result.append").run_id, run_id)
    eq(T.last("chat.graph_result.append").status, "stopped")
    eq(T.last("chat.graph_result.append").error, nil)
    local text, told = T.told(run_id)
    eq(text, ("The user stopped the workflow %s."):format(run_id == runs[1] and "first" or "second"))
    eq(told.stopped_by_user, true)
    eq(T.last("workflow.ended").stopped_by_user, true)
  end
end

do -- everybody hears that one began before the agent has the receipt, and of its end
  T.fresh()
  local run_id = T.start("a.mag").run_id
  local place = {}
  for i, kind in ipairs(T.kinds()) do place[kind] = i end
  eq(place["workflow.started"] < place["tool.result"], true)
  T.ended(run_id, "completed", {})
  for _, kind in ipairs { "workflow.started", "workflow.ended" } do
    local said = T.last(kind)
    T.same({ said.run_id, said.run_name, said.conversation_id }, { run_id, "a", "lead.tools:conversation" })
  end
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
  eq(all.ended[1].run_id, first)
  eq(all.ended[1].status, "completed")
end

do -- a workflow that isn't there: why
  T.fresh()
  eq(T.ask("mag-status", { run_id = "bad handle" }).status, "run_malformed")
  eq(T.ask("mag-status", { run_id = "mag-run-1" }).status, "run_unknown")
  eq(T.ask("mag-terminate", { run_id = "mag-run-1" }).status, "run_unknown")
end

-- === Agents of a workflow ===

local LATER = { run_id = nil } -- the outer workflow, set by `outer`
local function outer(settings)
  T.fresh(settings)
  LATER.run_id = T.start("outer.mag", { program = T.program { { "worker.run-tool", "stub" }, { "other.run-tool", "stub" } } }).run_id
  return T.worker(LATER.run_id), T.worker(LATER.run_id, "other.run-tool")
end

do -- one journal scan binds exact occurrences from failed and completed runs
  local failed, done, reads = "", "", 0
  local function visit(kind, ids, receive)
    eq(kind, "mag.arrival")
    reads = reads + 1
    local function output(run, id, name, value)
      receive("mag", { run_id = run, arrival_id = id, from = "worker", wire = "out",
        semantic_type_id = name, semantic_type = { kind = "primitive", name = name }, value = { value = value } })
    end
    if ids[failed] then
      output(failed, "arrival:1", "Bool", true)
      output(failed, "arrival:2", "Bool", false)
    end
    if ids[done] then
      output(done, "arrival:1", "Int", 0)
      output(done, "arrival:2", "Unit", nil)
    end
    output("another", "arrival:2", "Bool", true)
    return true
  end
  local worker, other = outer { visit_session = visit }
  failed = T.apply("fail.mag", { by = worker }).run_id
  done = T.apply("done.mag", { by = worker }).run_id
  T.ended(failed, "failed", { error = "timeout" })
  T.ended(done, "completed", { result = "ok" })
  eq(T.ask("mag-status", { run_id = failed }, worker).outputs, nil)
  eq(T.ask("mag-status", { run_id = failed, outputs = true }, other).error_code, "run_control_unauthorized")
  eq(reads, 0)
  local list = T.ask("mag-status", { run_id = failed, outputs = true }, worker).outputs
  eq(#list, 2)
  T.same(list[2], { from = "worker", wire = "out", arrival_id = "arrival:2", type = "Bool" })

  local program = T.program {
    { "flag", "prior", { run_id = failed, arrival_id = "arrival:2" } },
    { "count", "prior", { run_id = done, arrival_id = "arrival:1" } },
    { "finished", "prior", { run_id = done, arrival_id = "arrival:2" } },
  }
  for i, name in ipairs { "Bool", "Int", "Unit" } do
    program.program.actors[i].outputs = { { type_id = name, type = { kind = "primitive", name = name } } }
  end
  local function refused(by, why)
    local before = #T.all("mag.execute")
    has(T.prepare("use.mag", { by = by, program = program }).result().error, why)
    eq(#T.all("mag.execute"), before)
  end
  refused(other, "run_control_unauthorized")
  eq(reads, 1)
  local call = T.apply("use.mag", { by = worker, program = program })
  eq(reads, 2)
  local value = T.workflow.prior_value
  eq(value(call.run_id, failed, "arrival:2"), false)
  eq(value(call.run_id, done, "arrival:1"), 0)
  eq(json.encode(value(call.run_id, done, "arrival:2")), "null")

  local flag = program.program.actors[1]
  flag.outputs[1].type_id = "another.Bool"
  refused(worker, "different type IDs")
  flag.params.value.arrival_id = "arrival:404"
  refused(worker, "not a recorded output")
  flag.params.value.run_id = "mag-run-unknown"
  refused(worker, "run_unknown")
  flag.params.value.run_id = call.run_id
  refused(worker, "no confirmed ending")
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
    eq(replies[i].node_id, "worker.run-tool.workflow_results")
    eq(T.told(call.run_id), nil)
  end
  has(replies[1].value.before, "The MAG run you submitted earlier has finished")
  eq(#replies[1].value.text, 40005)
  eq(T.read_file(replies[1].value.output_path.value), replies[1].value.text)
  eq(replies[2].value.text, "worker failed")
  has(replies[3].value.before, "was stopped with mag-terminate")
  eq(T.last("chat.graph_result.append"), nil)

  local quick = T.apply("quick.mag", { by = worker })
  T.ended(quick.run_id, "completed", { result = { text = "x" } })
  eq(quick.result().output.status, "completed")
  eq(#T.all("mag.deferred_reply"), 3, "it doesn't get a quick one twice")
end

do -- it has ended before the result came: the user hears that once, and not what the result was
  for _, order in ipairs { "it was gone", "MAG refused the result" } do
    outer()
    local parent = T.start("parent.mag", { program = T.program { { "worker.run-tool", "stub" } } }).run_id
    local child = T.start("child.mag", { by = T.worker(parent) })
    if order == "it was gone" then T.ended(parent, "completed", {}) end
    T.ended(child.run_id, "completed", { result = { text = "secret" } })
    local refusal = { id = child.capability_id, accepted = false }
    if order ~= "it was gone" then T.mag("deferred_reply_received", refusal) end
    T.mag("deferred_reply_received", refusal)
    eq(T.told(child.run_id, parent) == nil, order == "it was gone")
    eq(#T.all("chat.error.append"), 1, order)
    eq(T.last("chat.error.append").title, "The result of a workflow is lost")
    eq(json.encode(T.last("chat.error.append")):find("secret", 1, true), nil)
    eq(T.last("chat.error.append").message, "Nobody hears how child ended: the agent that started it has ended")
  end
end

do -- a step that isn't an agent has no place for a result that comes later
  outer()
  local by = T.worker(LATER.run_id)
  by.is_no_agent = true
  local child = T.start("child.mag", { by = by }).run_id
  T.ended(child, "completed", { result = { text = "x" } })
  eq(T.last("chat.error.append").message, "Nobody hears how child ended: it was started by a step that isn't an agent")
end

for _, by in ipairs { "agent", "person" } do -- nobody misses the result when it was stopped on purpose
  local worker = outer()
  local child = T.start("child.mag", { by = worker }).run_id
  if by == "agent" then T.call("mag-terminate", { run_id = LATER.run_id }) else stop_by_person(LATER.run_id) end
  T.ended(LATER.run_id, "killed")
  T.ended(child, "completed", { result = { text = "late" } })
  eq(T.told(child, LATER.run_id), nil)
  eq(T.last("chat.error.append"), nil)
end

-- === When something breaks ===

do -- MAG is gone: every call that waits ends, and nothing new starts
  T.fresh()
  local background = T.start("background.mag").run_id
  local finished = T.start("finished.mag").run_id
  T.ended(finished, "completed", { result = { text = "the last thing MAG said" } })
  local starting, judged = T.apply("starting.mag"), T.prepare("judged.mag")
  local compiling = T.call("mag-preview", { file = "judged.mag" })
  local stop = T.call("mag-terminate", { run_id = background })
  for _, reason in ipairs { "MAG process disappeared", "again" } do
    T.say("example-agent", { kind = "lead.mag_lost", message = reason })
  end
  eq(starting.result().error, "mag: authority lost: MAG process disappeared")
  eq(compiling.result().error, "mag: authority lost: MAG process disappeared")
  eq(stop.result().error, "mag-terminate: MAG authority was lost before terminal confirmation")
  eq(T.run(judged).execute, nil)
  has(judged.result().error, "MAG execution authority was lost after this call was prepared; the workflow was not started")
  T.ended(background, "completed", {})
  eq(T.ask("mag-status", { run_id = finished }).run.status, "completed")
  has(T.told(finished), "the last thing MAG said")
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
