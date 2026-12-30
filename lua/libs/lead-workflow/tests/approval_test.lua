-- Whether a workflow may start: what the tool gate is told about it, and that
-- what runs is what was judged.
local T = dofile(_repo_root .. "/lua/libs/lead-workflow/tests/harness.lua")
local json = nefor.json
local eq, has = T.eq, T.has

-- What the example config says about commands, with a stand-in for the program that
-- judges them, and about a node that a config could add.
local function judge_command(policy, command)
  if command:find("rm", 1, true) then return "denied", "forbidden by the command classifier" end
  if command:find("ls", 1, true) then return "safe" end
  return "unsure", policy == "ReadOnly" and "not shown to be read-only" or "not shown to be safe"
end
local meanings = {
  ["shell.script"] = function(policy, args) return judge_command(policy, args.script) end,
  ["process.exec"] = function(policy, args) return judge_command(policy, require("nefor.shell").quote_argv(args.argv)) end,
  release = function() return "unsure", "it publishes a release" end,
}
T.approvals["nefor.factory.release"] = { noun = "release", cancel = { kind = "noop" },
  permission = { kind = "minimum", policy = "Default", reason = "it publishes a release" },
  judge = { kind = "capability", tool = "release", arguments = { "version" }, shown = "version" } }
local function decide_capability(capability, policy, args) return meanings[capability](policy, args) end

local function script(id, text) return { id, "shell-script", { script = text, cwd = "." } } end
local function exec(id, ...) return { id, "process-exec", { argv = { ... }, cwd = "." } } end
local function agent(id, policy)
  return { id .. ".run-tool", "run-tool", { tools = {}, tool_approval_policy = { constructor = policy } } }
end

-- What the gate hears about this workflow. `call.error` when it can't be judged.
local function judge(policy, nodes, settings, approvals)
  T.fresh(settings or { decide_capability = decide_capability })
  local call = T.prepare("a.mag", { policy = policy, approvals = approvals, program = T.program(nodes) })
  eq(#T.all("mag.execute"), 0, "nothing runs before the gate says so")
  call.error = call.result() and call.result().error
  eq(call.error == nil, call.prepared ~= nil)
  return call
end

do -- a workflow that only reads is safe, and runs without being compiled again
  local call = judge("ReadOnly", { script("list", "ls -la"), exec("show", "ls"), agent("reader", "ReadOnly") })
  eq(call.prepared.decision, "safe")
  eq(call.prepared.reason, nil)
  local execute = T.run(call).execute
  eq(execute.artifact.program.actors[1].params.value.script, "ls -la")
  eq(#T.all("mag.load"), 1)
end

do -- the command in the worker is judged before the planner has supplied any items
  T.fresh { decide_capability = decide_capability }
  local program = T.program({ { "work.input", "dynamic-each" } }, { { path = { "work" }, members = { "work.input" } } })
  program.program.operations = { {
    id = "work", on = { endpoint = { constructor = "ActorEndpoint", value = { id = "work.input" } } },
    collect = {}, inputs = {}, routes = {}, nodes = { { path = { "worker" }, members = { "task" } } },
    actors = T.program({ script("task", "rm -r build") }).program.actors,
  } }
  local call = T.prepare("items.mag", { policy = "ReadOnly", program = program })
  eq(call.prepared.decision, "denied")
  has(call.prepared.reason, "task (each item of work)")
  has(call.prepared.reason, "rm -r build")
  eq(T.last("mag.execute"), nil)
end

do -- a preview that omits a command has no say in approval
  T.fresh { decide_capability = decide_capability }
  local call = T.prepare("preview.mag", {
    policy = "ReadOnly", program = T.program { script("wipe", "rm -r build") }, preview = { "start → result" },
  })
  eq(call.prepared.decision, "denied")
  has(call.prepared.reason, "node `wipe` (shell script) `rm -r build`")
  eq(T.last("mag.execute"), nil)
end

do -- one denied node denies it, and the person reads about every node that isn't safe
  local call = judge("ReadOnly", { script("list", "ls"), script("wipe", "rm -r build"), script("build", "make all"),
    exec("wipe-one", "rm", "it's here") })
  eq(call.prepared.decision, "denied")
  eq(call.prepared.reason, table.concat({
    "the workflow declares 3 nodes not shown to be allowed under the ReadOnly approval policy:",
    "- node `wipe` (shell script) `rm -r build`: forbidden by the command classifier",
    "- node `build` (shell script) `make all`: not shown to be read-only",
    "- node `wipe-one` (process) `'rm' 'it'\\''s here'`: forbidden by the command classifier",
  }, "\n"))

  -- The gate refuses it. The file stays, to be fixed.
  T.cancel(call)
  eq(T.read_file(T.lead_folder() .. "/a.mag"), "source")
  eq(T.run(call).execute, nil)
  eq(call.result().error, "mag-apply: this call was not approved by the tool gate")
end

do -- an unsure one runs when the person approves it, as it was judged
  local call = judge("Default", { script("build", "make all"), script("list", "ls") })
  eq(call.prepared.decision, "unsure")
  eq(call.prepared.reason, "the workflow declares 1 node not shown to be allowed under the Default approval policy:\n"
    .. "- node `build` (shell script) `make all`: not shown to be safe")
  -- Also when the person changed the arguments while approving.
  call.message.args = { file = "other.mag", content = "other" }
  local execute = T.run(call).execute
  eq(execute.invocation_label, "a.mag")
  eq(execute.artifact.program.actors[1].params.value.script, "make all")
end

do -- the user sees the whole command that they decide about
  local long = "make " .. ("target "):rep(50) .. "\nrm -r build"
  has(judge("Default", { script("build", long) }).prepared.reason, "`" .. long .. "`")
end

do -- no agent gets more than the one that starts the workflow has, whatever the person would say
  local release = { "publish", "release", { version = "1.0" } }
  local call = judge("ReadOnly", { agent("reader", "ReadOnly"), agent("writer", "Default"), release })
  eq(call.error, table.concat({
    "mag-apply: the workflow does not satisfy its creator's approval ceiling:",
    "- node `writer.run-tool`: the agent's approval policy is wider than its creator's (requires Default)",
    "- node `publish`: it publishes a release (requires Default)",
  }, "\n"))
  eq(T.run(call).execute, nil)

  call = judge("Default", { agent("reader", "ReadOnly"), agent("writer", "Default"), release })
  eq(call.prepared.decision, "unsure")
  has(call.prepared.reason, "- node `publish` (release) `1.0`: it publishes a release")
end

do -- an agent of a workflow is judged by its own permission
  T.fresh { decide_capability = decide_capability }
  local outer = T.start("outer.mag", { program = T.program { { "worker.run-tool", "stub" } } }).run_id
  local call = T.prepare("inner.mag", { by = T.worker(outer), policy = "ReadOnly", program = T.program { script("build", "make") } })
  eq(call.prepared.decision, "unsure")
  has(call.prepared.reason, "under the ReadOnly approval policy")
end

do -- what can't be judged doesn't run, and the agent is told why
  local list = { script("list", "ls") }
  has(judge("Default", { { "x", "teleport" } }).error,
    "node `x`: the runtime did not advertise this factory's approval contract")
  has(judge("Default", { { "odd.run-tool", "run-tool" } }).error, "node `odd.run-tool`: invalid `tool_approval_policy`:")
  local function nobody_knows(name) return nil, "nobody can judge `" .. name .. "`" end
  eq(judge("Default", { list[1], script("other", "ls") }, { decide_capability = nobody_knows }).error,
    "mag-apply: the workflow could not be assessed:\n"
    .. "- node `list`: nobody can judge `shell.script`\n"
    .. "- node `other`: nobody can judge `shell.script`")
  has(judge("Default", list, { decide_capability = function() error("the classifier crashed", 0) end }).error,
    "the workflow could not be assessed: the classifier crashed")

  local approvals = {}
  for name, approval in pairs(T.approvals) do approvals[name] = approval end
  local shell = json.decode(assert(json.encode(approvals["nefor.factory.shell-script"])))
  shell.judge.arguments = { "script", "script" }
  approvals["nefor.factory.shell-script"] = shell
  has(judge("Default", list, nil, approvals).error, "node `list`: judge.arguments must list distinct parameters")
end

do -- the program that judges commands may take its time; a call cancelled meanwhile stops it
  local answer, stopped
  local settings = { decide_capability = function()
    return coroutine.yield(function(done) answer = done; return function() stopped = true end end)
  end }
  T.fresh(settings)
  local call = T.prepare("slow.mag", { program = T.program { script("list", "ls") } })
  eq(call.prepared, nil)
  answer("denied", "no")
  eq(T.last("tool.prepared").decision, "denied")

  T.fresh(settings)
  call = T.prepare("slow.mag", { program = T.program { script("list", "ls") } })
  T.cancel(call)
  eq(stopped, true)
  answer("safe")
  eq(T.last("tool.prepared"), nil)
end

do -- a Lua error reading MAG's reply ends this call without approving it
  T.fresh()
  local message = T.call_message("mag-apply", { file = "broken.mag", content = "source" })
  message.kind = "lead-workflow.tool.prepare"
  T.say("tool-gate", message)
  local program = require("libs.mag-workspace.program")
  local read = program.read
  local function broken() error("cannot read the workflow", 0) end
  program.read = broken
  local ok, err = pcall(T.compiled)
  program.read = read
  assert(not ok and err == "cannot read the workflow", tostring(err))
  local result = assert(T.last("tool.result"), "the gate is still waiting for the decision")
  eq(result.id, message.id)
  has(result.error, err)
  eq(T.last("tool.prepared"), nil)
  eq(T.last("mag.execute"), nil)
end

do -- a workflow that doesn't compile: the agent reads what the compiler says
  T.fresh()
  local message = T.call_message("mag-apply", { file = "broken.mag", content = "nonsense" })
  message.kind = "lead-workflow.tool.prepare"
  T.say("tool-gate", message)
  T.not_compiled("parse error at 1:1")
  eq(T.last("tool.result").error, "compilation failed:\nparse error at 1:1")
  eq(T.last("tool.prepared"), nil)
end

do -- only the call of an agent starts a workflow, as MAG stamped it and the gate passed it on
  local function refused(change, sender)
    T.fresh()
    local message = T.call_message("mag-apply", { file = "forged.mag", content = "source" }, T.lead(), "ReadOnly")
    message.kind = "lead-workflow.tool.prepare"
    change(message)
    T.say(sender or "tool-gate", message)
    eq(T.compiling(), nil)
    eq(nefor.fs.exists(T.lead_folder()), false, "it writes no file")
    return T.last("tool.result")
  end
  eq(refused(function(call) call.invocation = nil end).error,
    "mag-apply: only an agent can start a workflow, and this call has no `invocation` that names one")
  has(refused(function(call) call.invocation.creator_policy = nil end).error, "missing invocation creator policy")
  has(refused(function(call) call.invocation.creator_policy = "Unknown" end).error, "creator_policy")
  has(refused(function(call) call.approval_policy = "Default" end).error, "gate policy contradicts the creator's declaration")
  has(refused(function(call) call.caller_id = "other/call" end).error, "does not match the gate's call")
  has(refused(function(call) call.from = "other.run-tool" end).error, "does not match the gate's call")
  has(refused(function(call) call.invocation.session_id = "earlier" end).error, "invocation session is no longer active")
  eq(refused(function() end, "somebody"), nil, "whoever isn't the gate gets no answer")
end

do -- someone else can't run what was judged for this agent
  T.fresh()
  local call = T.prepare("a.mag")
  call.message.invocation.actor_id, call.message.from = "other.run-tool", "other.run-tool"
  eq(T.run(call).execute, nil)
  eq(call.result().error, "mag-apply: creator changed since assessment")
end
