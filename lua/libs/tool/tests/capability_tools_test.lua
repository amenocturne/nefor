-- The way of a call to a file or a command: from the gate or from MAG, through
-- the actions, to a line for the program that does it, and back.
package.path = _repo_root .. "/plugins/basic-tools/lua/?/init.lua;"
  .. _repo_root .. "/plugins/tool-gate/lua/?/init.lua;" .. package.path
local file_tools = require("runtime.files")
local new_gate = require("runtime.gate").new
local private_bodies = require("libs.private-bodies")
local action = require("nefor.action_protocol")
local new_actions = require("libs.actions.actor").new
---@type fun(actual: any, expected: any, what?: string|number)
local eq = require("tests.lua.eq")
local json = nefor.json

-- === One bus, with what is on it ===

local sent, waiting, actors, running

-- Everyone reads what is published, in order.
local function run()
  if running then return end
  running = true
  while waiting[1] do
    local entry = table.remove(waiting, 1)
    for _, actor in ipairs(actors) do actor.receive_msg(entry) end
  end
  running = false
end

local function publish(payload, target)
  local message = json.decode(payload)
  message.payload = payload
  sent[#sent + 1] = message
  waiting[#waiting + 1] = { origin = "step", target = target, payload = payload }
end
nefor.engine.send = publish
local function says(from, body)
  nefor.engine.send(json.encode { type = "event", from = from, body = body })
  run()
end

-- What was published last of this kind, about this id.
local function last(kind, id)
  for i = #sent, 1, -1 do
    local body = sent[i].body
    if body.kind == kind and (id == nil or body.id == id) then return body, sent[i].from end
  end
  return {}
end
local function answer(id) return last("tool.result", id) end
local function has(text, part)
  if not tostring(text):find(part, 1, true) then error(("expected %q in: %s"):format(part, tostring(text)), 2) end
end

-- Puts the program of `actor` on the bus: `program.lines` is what it was told,
-- `program.says` is a line of its own. `refuse` is why it takes no more lines.
local function start(actor)
  local program = { lines = {} }
  actor.child = { write = function(_, line)
    if program.refuse then return nil, program.refuse end
    program.lines[#program.lines + 1] = json.decode(line)
    return true
  end }
  function program.says(line)
    actor.on_stdout(json.encode(line))
    run()
  end
  function program.last() return program.lines[#program.lines] end
  function program.answers(output) program.says { id = program.last().id, output = output } end
  actors[#actors + 1] = actor
  return program
end

-- The actions and the file tools, as a composition with these settings.
local actions, basic, files
local function empty_bus() sent, waiting, actors, running = {}, {}, {}, false end
local function fresh(options, action_options, starting)
  empty_bus()
  action_options = action_options or {}
  action_options.name = "actions"
  actions = new_actions(action_options)
  local settings = { gate = "tool-gate", binary = "/bin/basic-tools", actions = actions,
    limits = { result_bytes = 12345, preview_bytes = 4096, edited_file_bytes = 2, image_file_bytes = 3, sent_image_bytes = 4,
      command_output_bytes = 5 },
    decide_write = function(args)
      if args.path == "scratch.txt" then return "safe" end
      return "denied", "the destination is not scratch.txt"
    end }
  for key, value in pairs(options or {}) do settings[key] = value end
  basic = file_tools(settings)
  actors[1] = actions
  files = start(basic)
  says("tool-gate", { kind = "tool-gate.hello" })
  if not starting then files.says { ready = true } end
end

local function gate(what, id, name, args, policy)
  says("tool-gate", { kind = "basic-tools.tool." .. what, id = id, name = name, args = args, approval_policy = policy })
end
local function invoke(id, name, args) gate("invoke", id, name, args) end
local function act(from, id, operation, args)
  says(from, action.request { executor = "actions", id = id, operation = operation, args = args })
end
local function stop(from, id) says(from, action.cancel { executor = "actions", id = id }) end

local NO_TIMEOUT = { present = false, milliseconds = 0 }
local SLEEP = { script = "sleep 9", cwd = ".", timeout = NO_TIMEOUT }

-- === Settings, and what is offered ===

do -- a config has to say what a write means
  local ok, problem = pcall(file_tools, { gate = "tool-gate", binary = "/bin/basic-tools", limits = { result_bytes = 1 },
    actions = new_actions { name = "actions" } })
  assert(not ok)
  has(problem, "`write_file`: approval.Default.decide is not defined")
end

do -- the gate and everyone else hear of the tools once the program is ready
  fresh()
  local file = assert(io.open(_repo_root .. "/lua/libs/tool/tests/fixtures/basic-tools-advertisement.json"))
  eq(last("tool-gate.tools.advertise"), json.decode(file:read("a")))
  file:close()
  eq(basic.command, { "/bin/basic-tools", "--read-file-max-bytes", "12345", "--edit-file-max-bytes", "2",
    "--image-file-max-bytes", "3", "--sent-image-max-bytes", "4", "--command-output-max-bytes", "5" })
  eq(last("basic-tools.hello").kind, "basic-tools.hello")
end

-- === A call of the gate ===

do -- its arguments are checked, the program does it, and its answer is the call's
  fresh()
  for id, case in pairs {
    a = { "read_file", { path = "x", max_bytes = 20000 }, "read_file: argument `max_bytes` must be at most 12345, got 20000" },
    b = { "write_file", { path = "x", new_string = "y", mode = "append" },
      "write_file: unknown argument `mode`; accepted arguments: path, new_string, cwd, old_string" },
    c = { "write_file", { path = "x", new_string = "y", cwd = "relative" }, "write_file: cwd must be an absolute directory path" },
  } do
    invoke(id, case[1], case[2])
    eq(answer(id).error, case[3])
  end
  eq(files.lines, {})

  invoke("read", "read_file", { path = "README.md", offset = 2 })
  eq(#files.lines, 1)
  eq({ files.last().operation, files.last().args }, { "read_file", { path = "README.md", offset = 2 } })
  files.answers("text")
  eq({ answer("read").output, select(2, answer("read")) }, { "text", "basic-tools" })
  invoke("write", "write_file", { path = "a/b", new_string = "", cwd = "/tree/" })
  eq(files.last().args, { path = "/tree/a/b", new_string = "" })
  files.says { id = files.last().id, error = "disk full" }
  eq(answer("write").error, "disk full")
  local image = { media_type = "image/png", filename = "a.png", data = "YQ==" }
  invoke("image", "read_image", { path = "a.png" })
  files.answers(image)
  for key, value in pairs(image) do eq(answer("image").output[key], value) end
end

do -- what it means under each policy; nothing is done meanwhile
  fresh()
  for i, case in ipairs {
    { "read_file", "x", "ReadOnly", "safe" }, { "read_file", "x", "Default", "safe" }, { "read_image", "x", "ReadOnly", "safe" },
    { "write_file", "scratch.txt", "ReadOnly", "denied", "it writes a file" }, { "write_file", "scratch.txt", "Default", "safe" },
    { "write_file", "x", "Default", "denied", "the destination is not scratch.txt" },
  } do
    gate("prepare", "p" .. i, case[1], { path = case[2], new_string = case[1] == "write_file" and "" or nil }, case[3])
    eq({ last("tool.prepared", "p" .. i).decision, last("tool.prepared", "p" .. i).reason }, { case[4], case[5] }, i)
  end
  gate("cancel", "p2")
  eq(files.lines, {})
  invoke("p1", "read_file", { path = "x" })
  eq(files.last().operation, "read_file")
end

do -- cancelling a write only means that nobody waits for it
  fresh()
  invoke("write", "write_file", { path = "scratch.txt", new_string = "x" })
  gate("cancel", "write")
  eq(#files.lines, 1)
  files.answers("written")
  eq(answer("write"), {})
end

do -- the program takes no more lines: that call failed, and only that one
  fresh()
  invoke("before", "read_file", { path = "x" })
  local before = files.last().id
  files.refuse = { code = "invalid_framing", message = "bad line" }
  invoke("refused", "read_file", { path = "x" })
  files.refuse = nil
  has(answer("refused").error, "bad line")
  eq(answer("before"), {})
  files.says { id = before, output = "text" }
  eq(answer("before").output, "text")
end

-- === Actions, which workflows ask for directly ===

do -- a shell step of a workflow
  fresh()
  local messages, steps = {}, require("nodes.actions")
  local step = steps.new(function(body) messages[#messages + 1] = body end, "actions")
  step { kind = "graph.node.shell_script", run_id = "run", node_id = "tests", firing_id = "1",
    params = { script = "just test", cwd = "/tree", timeout = NO_TIMEOUT }, context = { scope = "run" } }
  local asked = assert(messages[1])
  says(steps.name, asked)
  eq({ files.last().operation, files.last().args.script, files.last().args.cwd }, { "shell.script", "just test", "/tree" })
  files.answers { stdout = "ok", stderr = "", termination = { kind = "code", code = 0 } }
  step(last("action.result", asked.id))
  local done = assert(messages[2])
  eq({ done.kind, done.outputs[1].value.stdout }, { "graph.node.done", "ok" })
end

do -- each caller has ids of its own
  fresh()
  act("one", "same", "read_file", { path = "x" })
  act("one", "same", "read_file", { path = "x" })
  eq(files.lines, { { id = files.last().id, operation = "read_file", args = { path = "x" } } })
  local first = files.last().id
  act("two", "same", "read_file", { path = "x" })
  local second = files.last().id
  eq(#files.lines, 2)
  stop("three", "same")
  files.says { id = first, output = "text" }
  eq({ last("action.result").caller, last("action.result").output }, { "one", "text" })
  stop("two", "same")
  act("one", "same", "read_file", { path = "x" })
  local before = #sent
  for _, late in ipairs { first, second } do files.says { id = late, output = "late" } end
  eq(#sent, before)
  files.answers("new")
  eq(last("action.result").output, "new")
end

do -- a command says what it prints, and can be stopped, once, by who started it
  fresh()
  for _, command in ipairs { { "shell.script", { script = "cat", cwd = "/p", timeout = { present = true, milliseconds = 100 }, stdin = "in" } },
    { "process.exec", { argv = { "cat" }, cwd = "/p", timeout = NO_TIMEOUT } } } do
    act("one", "command", command[1], command[2])
    local line = files.last()
    eq({ line.operation, line.args }, command)
    files.says { id = line.id, stream = "stdout", text = "partial", skipped_bytes = 17 }
    local stream = last("action.stream", "command")
    eq({ stream.stream, stream.text, stream.skipped_bytes }, { "stdout", "partial", 17 })
    stop("two", "command")
    eq(files.last(), line)
    local count = #files.lines
    stop("one", "command")
    stop("one", "command")
    eq({ #files.lines, files.last() }, { count + 1, { id = line.id, operation = "capability.cancel" } })
    files.says { id = line.id, error = "cancelled" }
    eq(last("action.result"), {})
  end
end

do -- something that no program does
  fresh()
  act("one", "a", "format_disk", {})
  eq(last("action.result", "a").error, "Unknown action operation")
end

do -- the folder's instructions come first, now or later, and the action runs once
  local go
  fresh(nil, { before_dispatch = function(_, proceed) go = proceed end })
  act("mag", "read", "read_file", { path = "x" })
  eq(#files.lines, 0)
  go()
  eq(#files.lines, 1)
  files.answers("text")
  eq(last("action.result", "read").output, "text")
  act("mag", "stopped", "read_file", { path = "x" })
  stop("mag", "stopped")
  go()
  eq(#files.lines, 1)
end

do -- what comes before the program is ready waits for it, in order, unless it is stopped
  fresh(nil, nil, true)
  for _, id in ipairs { "first", "stopped", "last" } do act("mag", id, "read_file", { path = id }) end
  stop("mag", "stopped")
  eq({ files.lines, last("action.result") }, { {}, {} })
  files.says { ready = true }
  eq({ #files.lines, files.lines[1].args.path, files.lines[2].args.path }, { 2, "first", "last" })
  files.answers("text")
  eq(last("action.result", "last").output, "text")

  fresh(nil, nil, true)
  act("mag", "read", "read_file", { path = "x" })
  actions.process_lost("basic-tools")
  run()
  has(last("action.result", "read").error, "accepted outcomes are unknown")
end

do -- a line that nefor can't handle fails its own call, not those around it
  local answers = {}
  fresh { actions = { private_answers = actions.private_answers, attach_peer = function()
    return { ready = function() return true end, result = function(id, body)
      if body.output == "broken" then error("no such field") end
      answers[#answers + 1] = { id, body.output or body.error }
    end }
  end } }
  for id, output in ipairs { "fine", "broken", "fine too" } do basic.on_stdout(json.encode { id = tostring(id), output = output }) end
  eq({ #answers, answers[1], answers[2][1], answers[3] }, { 3, { "1", "fine" }, "2", { "3", "fine too" } })
  has(answers[2][2], "no such field")
end

-- === Who is gone ===

do -- the program: nobody knows what its calls did
  fresh()
  act("mag", "read", "read_file", { path = "x" })
  local id = files.last().id
  actions.process_lost("basic-tools")
  run()
  has(last("action.result", "read").error, "accepted outcomes are unknown")
  local before = #sent
  files.says { id = id, output = "late" }
  actions.process_lost("basic-tools")
  act("mag", "next", "read_file", { path = "x" })
  eq(#sent, before + 2)
  eq(last("action.result", "next").error, "Action backend is not ready")
end

do -- the caller: its commands stop, and those of others go on
  fresh()
  act("other", "command", "shell.script", SLEEP)
  local others = files.last().id
  act("mag", "command", "shell.script", SLEEP)
  local id = files.last().id
  act("mag", "file", "read_file", { path = "x" })
  actions.process_lost("mag")
  eq({ #files.lines, files.last() }, { 4, { id = id, operation = "capability.cancel" } })
  files.says { id = id, output = "late" }
  eq(last("action.result"), {})
  files.says { id = others, output = "done" }
  eq(last("action.result").caller, "other")
end

-- === File calls of MAG ===

local sequence = 0
local function execute(id, name, args, fields)
  sequence = sequence + 1
  local body = { kind = "basic-tools.file.execute", id = id, sequence = sequence, name = name, args = args, subscribed = true,
    from = "node", invocation = { session_id = "s", actor_id = "node", capability_id = id } }
  for key, value in pairs(fields or {}) do body[key] = value end
  says("mag", body)
end

do -- they run in MAG's order, also when the folder of a later one is known first
  local known = {}
  fresh { before_dispatch = function(request, go_on) known[request.id] = go_on end }
  execute("one", "read_image", { path = "one" })
  execute("two", "read_image", { path = "two" })
  known.two()
  run()
  eq(files.lines, {})
  known.one()
  run()
  eq({ files.lines[1].args.path, files.lines[2].args.path }, { "one", "two" })
  execute("again", "read_image", { path = "x" }, { sequence = 1 })
  execute("command", "shell.script", SLEEP)
  eq(known.again or known.command, nil, "an old one, or one that is no file call")
end

do -- a bug in what comes before a call doesn't hold up the calls after it
  fresh { before_dispatch = function(request, go_on)
    if request.id == "bug" then error("a bug") end
    go_on()
  end }
  assert(not pcall(execute, "bug", "read_image", { path = "one" }))
  running = false
  execute("next", "read_image", { path = "two" })
  eq({ #files.lines, files.lines[1].args.path }, { 1, "two" })
end

do -- what is read goes to MAG without being saved twice; the bus carries only a mark
  fresh()
  execute("read", "read_file", { path = "x" })
  files.answers("the text")
  eq(answer("read").output, "the text")
  local mark
  for _, message in ipairs(sent) do
    if message.body.kind == "action.result.pending" then mark = message
    elseif message.body.id ~= "read" then assert(not message.payload:find("the text", 1, true)) end
  end
  local before = #sent
  says("actions", mark.body)
  eq(#sent, before + 1, "a mark counts once")

  execute("nobody", "read_file", { path = "x" }, { subscribed = false })
  eq(#files.lines, 2)
  before = #sent
  files.answers("the text")
  eq(#sent, before)

  execute("long", "read_file", { path = "x" })
  files.answers(("x"):rep(40 * 1024))
  has(answer("long").output_path, nefor.fs.data_root() .. "/tool-results/s/")
end

do -- with a place to leave it, MAG gets what was read there
  local replies = private_bodies.new()
  fresh { file_replies = replies }
  execute("read", "read_file", { path = "x" })
  files.answers("the text")
  local receipt = last("tool.result.pending", "read")
  eq({ receipt.failed, answer("read") }, { false, {} })
  local reply = assert(replies.take(receipt))
  eq({ reply.id, reply.name, reply.output, replies.take(receipt) }, { "read", "read_file", "the text" })

  execute("left", "read_file", { path = "x" })
  says("mag", { kind = "basic-tools.file.detach", id = "left" })
  local before = #sent
  files.answers("the text")
  eq(#sent, before, "MAG doesn't wait for it any more")

  execute("gone", "read_file", { path = "x" })
  files.says { id = files.last().id, error = "no such file" }
  eq(last("tool.result.pending", "gone").failed, true)
end

do -- MAG is gone: a read is forgotten, a write that waited is given up, and that is no loss of the tools
  fresh { file_replies = private_bodies.new(), prepared_writes = { cwd = "/tree", decide = function() return "safe" end } }
  execute("read", "read_file", { path = "x" })
  local read = files.last().id
  says("tool-gate", { kind = "basic-tools.tool.prepare", id = "write", file_approval_id = "outer", name = "write_file",
    approval_policy = "Default", args = { path = "y", new_string = "z" } })
  basic.dependency_lost("mag")
  basic.dependency_lost("mag")
  local before = #sent
  files.says { id = read, output = "late" }
  files.says { id = "write", output = { handle = "h", resolved = "/tree/y" } }
  for i = before + 1, #sent do assert(sent[i].body.kind:find("^action")) end
  eq({ #files.lines, files.last() }, { 3, { id = "write", operation = "write.discard" } })
end

-- === Writes that a person or a rule allows ===

do -- in its own folder an agent may always write, wherever a link in the path leads
  fresh { prepared_writes = { cwd = "/tree", decide = function() return "denied", "outside" end,
    own_folder = function(call) return call.invocation and call.invocation.run_id == "run" and "/runs/run/agent/" or nil end } }
  local function decides(id, policy, run_id, resolved)
    says("tool-gate", { kind = "basic-tools.tool.prepare", id = id, file_approval_id = id .. " outer", name = "write_file",
      approval_policy = policy, invocation = { run_id = run_id }, args = { path = "answer.json", new_string = "1" } })
    files.says { id = id, output = { handle = "handle", resolved = resolved } }
    return last("tool.prepared", id).decision
  end
  for _, policy in ipairs { "ReadOnly", "Default" } do
    eq(decides(policy .. " own", policy, "run", "/runs/run/agent/answer.json"), "safe")
    eq(decides(policy .. " outside", policy, "run", "/runs/run/other/answer.json"), "denied")
    eq(decides(policy .. " beside", policy, "run", "/runs/run/agent2/answer.json"), "denied")
    eq(decides(policy .. " nobody", policy, "elsewhere", "/runs/run/agent/answer.json"), "denied")
  end
end

do -- the program looks up the destination, the decision is about that, and MAG says when it is written
  local decision = "unsure"
  fresh { prepared_writes = { cwd = "/tree", decide = function(path)
    eq(path, "/tree/a.txt")
    if decision == "raises" then error("a mistake in the rule", 0) end
    return decision, "ask the person"
  end } }
  local function prepare(id, policy)
    says("tool-gate", { kind = "basic-tools.tool.prepare", id = id, file_approval_id = id .. " outer", name = "write_file",
      approval_policy = policy, args = { path = "a.txt", new_string = "first" } })
  end
  local function found(id) files.says { id = id, output = { handle = "handle of " .. id, resolved = "/tree/a.txt" } } end
  local function allow(id) says("tool-gate", { kind = "tool.file_allowed", id = id .. " outer" }) end
  local function close(id) says("tool-gate", { kind = "tool.result", id = id .. " outer", error = "denied" }) end
  local function write(id, prepared, fields)
    fields = fields or {}
    fields.preparation_id = prepared or id
    execute(id .. " outer", "write_file", { path = "a.txt", new_string = "edited" }, fields)
  end
  local function decided(id) return last("tool.prepared", id).decision end
  local function operations()
    local out = {}
    for i, line in ipairs(files.lines) do out[i] = line.operation:sub(#"write." + 1) .. " " .. line.id end
    files.lines = {}
    return out
  end
  local NOT_PREPARED = "Approved write preparation unavailable"

  prepare("allowed", "Default")
  eq(decided("allowed"), nil)
  found("allowed")
  eq(decided("allowed"), "unsure")
  allow("allowed")
  close("allowed")
  write("allowed")
  eq({ files.last().handle, files.last().args.new_string }, { "handle of allowed", "edited" })
  files.answers("written")
  eq(last("tool.result", "allowed outer").output, "written")
  eq(operations(), { "prepare allowed", "execute allowed" })

  prepare("unwatched", "Default")
  found("unwatched")
  allow("unwatched")
  write("unwatched", nil, { subscribed = false })
  local before = #sent
  files.answers("written")
  eq({ #sent, operations() }, { before, { "prepare unwatched", "execute unwatched" } }, "nobody waits for it, and it is written")

  prepare("read only", "ReadOnly")
  eq(decided("read only"), "denied")
  allow("read only")
  write("read only")
  eq({ answer("read only outer").error, operations() }, { NOT_PREPARED, {} })

  prepare("denied", "Default")
  close("denied")
  found("denied")
  eq({ decided("denied"), operations() }, { nil, { "prepare denied", "discard denied" } })

  prepare("not allowed", "Default")
  found("not allowed")
  write("not allowed")
  eq({ answer("not allowed outer").error, operations() }, { NOT_PREPARED, { "prepare not allowed", "discard not allowed" } })

  prepare("swapped", "Default")
  found("swapped")
  allow("swapped")
  write("swapped", "allowed")
  eq({ answer("swapped outer").error, operations() }, { NOT_PREPARED, { "prepare swapped", "discard swapped" } })

  prepare("given up", "Default")
  found("given up")
  allow("given up")
  says("mag", { kind = "basic-tools.file.abandon", id = "given up outer" })
  eq(operations(), { "prepare given up", "discard given up" })

  for problem, answered in pairs {
    ["decision is invalid"] = "invalid", ["could not be decided: `prepared_writes.decide` failed: a mistake in the rule"] = "raises",
  } do
    decision = answered
    prepare(answered, "Default")
    found(answered)
    has(answer(answered).error, problem)
    allow(answered)
    write(answered)
    eq({ decided(answered), operations() }, { nil, { "prepare " .. answered, "discard " .. answered } })
  end
end

-- === The gate's own program ===

local GATE_LIMITS = { result_bytes = 32 * 1024, preview_bytes = 4 * 1024, instruction_files = 50, instruction_levels = 4 }

do -- the client gives replies to its caller without publishing on the bus
  empty_bus()
  local reply
  local client = require("tool-gate").new {
    program = "binary", deny = { "shell", "delete" },
    on_message = function(body) reply = body end,
  }
  local program = start(client)
  eq(client.command, { "binary", "--deny", "shell", "--deny", "delete" })
  program.says { ready = true }
  eq(reply, nil)
  local mode = { kind = "tool-gate.set_mode", mode = "safe" }
  assert(client.tell("reader", mode))
  eq(program.last(), { from = "reader", body = mode })
  program.says { kind = "tool-gate.mode_changed", mode = "safe" }
  eq(reply, { kind = "tool-gate.mode_changed", mode = "safe" })
  eq(sent, {})
end

do -- it reads what concerns it, in order, with who said it; its lines are published under its name
  empty_bus()
  local program = start(new_gate("tool-gate", "binary", { cwd = "/repo", limits = GATE_LIMITS }))
  program.says { ready = true }
  program.says { kind = "tool-gate.mode_changed", mode = "safe" }
  for i, kind in ipairs { "tool-gate.hello", "tool-gate.mode_changed" } do
    eq({ sent[i].from, sent[i].body.kind }, { "tool-gate", kind })
  end
  says("basic-tools", { kind = "tool-gate.tools.advertise", source = "basic-tools", tools = { { name = "broken", display = {} } } })
  has(json.encode(sent[#sent].body), "Invalid display for broken")
  eq(program.lines, {})

  local warn, warnings = nefor.log.warn, {}
  local function record_warning(message) warnings[#warnings + 1] = message end
  nefor.log.warn = record_warning
  says("nefor-tui", { kind = "tool.permission_response", id = "one", decision = "deny" })
  says("tool-gate", { kind = "tool.permission_response", id = "own", decision = "approve" })
  says("mag", { kind = "basic-tools.file.detach", id = "none of its business" })
  eq(#warnings, 0)
  program.refuse = { code = "unavailable", message = "it is gone" }
  says("mag", { kind = "tool-gate.tool.invoke", id = "refused", name = "read_file", args = { path = "x" } })
  program.refuse = nil
  eq(answer("refused").error, "Tool gate invocation refused: it is gone")
  eq(#warnings, 1, "of a call that says nothing about its caller")
  nefor.log.warn = warn
  says("mag", { kind = "tool-gate.tool.invoke", id = "two", name = "read_file", args = { path = "x" } })
  eq(answer("two"), {})
  eq({ #program.lines, program.lines[1], program.lines[2].body.id },
    { 2, { from = "nefor-tui", body = { kind = "tool.permission_response", id = "one", decision = "deny" } }, "two" })
end

-- A gate that reads this folder, an MAG run of the lead's, and a tool that takes a path.
local FOLDER = nefor.fs.data_root() .. "/repo"
local git -- what git was asked last, until a test lets it answer
local function capture_git(options)
  git = options
  return {}
end
nefor.spawn = capture_git
local function lead_with_gate(options)
  options.cwd, options.limits = FOLDER, GATE_LIMITS
  assert(nefor.fs.mkdir_p(FOLDER))
  local file <close> = assert(io.open(FOLDER .. "/AGENTS.md", "w"))
  file:write("Write tests.")
  fresh()
  git = nil
  local actor = new_gate("tool-gate", "binary", options)
  actor.read_old(options.saved or {})
  local program = start(actor)
  if options.starts then says("sessions", { kind = "sessions.session_start", session_id = "s", producer_id = "p" }) end
  says("mag", { kind = "mag.run_started", run_id = "lead", run_name = "lead", session_id = "s", scope = "probe", principal = "lead" })
  says("reader", { kind = "tool-gate.tools.advertise", source = "reader", tools = { { name = "read_file",
    context = { folders = { { from = "file_path", arg = "path" } } }, display = require("nefor.tool_display").generic("read") } } })
  program.lines = {}
  local function reads(id, fields, scope)
    id = (scope or "probe") .. "/" .. id
    local body = { kind = "tool-gate.tool.invoke", id = id, from = "lead.run-tool", name = "read_file",
      args = { path = FOLDER .. "/a.lua" }, invocation = { session_id = "s", run_id = "lead", run_scope = "probe",
        actor_id = "lead.run-tool", capability_id = id, principal = "lead" } }
    for key, value in pairs(fields or {}) do body.invocation[key] = value end
    says("mag", body)
  end
  -- What the gate was told, by kind.
  local function forwarded()
    local out = {}
    for i, line in ipairs(program.lines) do out[i] = line.body.kind:gsub("^tool%-gate%.", "") end
    return out
  end
  return reads, forwarded, actor, program
end
-- Git finds the folder in this repository.
local function git_answers(root)
  git.on_stdout(root)
  git.on_exit(0)
  run()
end
local function notices()
  local texts = {}
  for _, message in ipairs(sent) do
    if message.body.kind == "chat.instruction.notice" then texts[#texts + 1] = message.body.text end
  end
  return texts
end

do -- an agent hears once in a session which instructions a folder has, also when the session is opened again
  local function hears(saved)
    local reads, forwarded = lead_with_gate { session_id = saved and "s", saved = saved, starts = not saved }
    for _, id in ipairs { "one", "two" } do
      reads(id)
      git_answers(FOLDER)
    end
    eq(forwarded(), { "tool.invoke", "tool.invoke" })
    local rows = {}
    for i, message in ipairs(sent) do rows[i] = { origin = "step", payload = message.payload } end
    return notices(), rows
  end
  local heard, rows = hears()
  eq(#heard, 1)
  has(heard[1], "- AGENTS.md")
  eq((hears(rows)), {})
end

do -- a call waits until git says which repository its folder is in, and what comes after it waits too
  local reads, forwarded, actor = lead_with_gate { session_id = "s" }
  reads("one")
  says("nefor-tui", { kind = "tool-gate.set_mode", mode = "safe" })
  eq({ forwarded(), notices() }, { {}, {} })
  eq({ table.unpack(git.command, 5) }, { "git", "-C", FOLDER, "rev-parse", "--show-toplevel" })
  git_answers(FOLDER)
  eq(forwarded(), { "tool.invoke", "set_mode" })
  eq(#notices(), 1)

  local scope
  actor.resolve_scope(FOLDER, function(found) scope = found end)
  run()
  git_answers("/elsewhere")
  eq({ scope.root, scope.scope }, { "/elsewhere", "git_repo" })
end

do -- a notice says who it is for, and nobody hears one for a call that MAG doesn't confirm
  local reads, forwarded = lead_with_gate { session_id = "s" }
  for _, claim in ipairs { { run_id = "another" }, { session_id = "another" }, { principal = "subagent" }, { run_scope = "another" },
    { actor_id = "another" }, { capability_id = "probe/another" } } do
    reads("forged", claim)
  end
  says("mag", { kind = "mag.run_started", run_id = "direct", run_name = "x", session_id = "s", scope = "direct", principal = "untrusted" })
  reads("untrusted", { run_id = "direct", run_scope = "direct", principal = "untrusted" }, "direct")
  eq({ git, #forwarded(), notices() }, { nil, 7, {} }, "the gate still decides about these calls")
  reads("one")
  git_answers(FOLDER)
  local notice = last("chat.instruction.notice")
  eq({ notice.notice_id, notice.path, notice.invocation.capability_id }, { "lead:s:git_repo:" .. FOLDER, FOLDER, "probe/one" })
end

do -- the bus hears in which project a conversation works, for a call that runs and for an action
  local _, _, actor, program = lead_with_gate { session_id = "s", publish_action_scope = true,
    action_contexts = { { name = "shell.script", context = { folders = { { from = "cwd", arg = "cwd" } } } } } }
  local caller = { session_id = "s", run_id = "lead", run_scope = "probe", actor_id = "lead.run-tool",
    capability_id = "probe/one", principal = "lead", conversation_id = "talk" }
  program.says { kind = "reader.tool.invoke", id = "gate-1", name = "read_file", args = { path = FOLDER .. "/a.lua" }, invocation = caller }
  eq(last("reader.tool.invoke").id, "gate-1")
  git_answers("/project")
  eq({ last("tool.action_scope_entered").root, last("tool.action_scope_entered").invocation.conversation_id }, { "/project", "talk" })

  local went_on = false
  actor.announce_folders({ id = "probe/one", from = "lead.run-tool", operation = "shell.script", args = { cwd = FOLDER }, invocation = caller },
    function() went_on = true end)
  run()
  git_answers(FOLDER)
  eq({ went_on, #notices() }, { false, 1 }, "its instruction files come first")
  git_answers("/project2")
  eq({ went_on, last("tool.action_scope_entered").root }, { true, "/project2" })
end

do -- without an answer of git, the call goes on
  local reads, forwarded = lead_with_gate { session_id = "s" }
  reads("one")
  git.on_stderr("fatal: cannot change to '" .. FOLDER .. "'")
  git.on_exit(128)
  eq({ forwarded(), notices() }, { { "tool.invoke" }, {} })
end

do -- a result that is too long for a model goes to a file; a second one of the same id to another
  local _, _, _, program = lead_with_gate { session_id = "s" }
  program.says { kind = "tool.result", id = "small", output = "text" }
  eq(answer("small"), { kind = "tool.result", id = "small", output = "text" })
  local paths = {}
  for i, letter in ipairs { "a", "b" } do
    program.says { kind = "tool.result", id = "long/../1", name = "read_file", output = letter:rep(40 * 1024) }
    local result = answer("long/../1")
    paths[i] = result.output_path
    eq(result.name, "read_file")
    has(result.output, "[Output written to " .. paths[i] .. "; 40960 bytes; truncated preview below]\n\n" .. letter:rep(4096) .. "\n\n")
    has(paths[i], nefor.fs.data_root() .. "/tool-results/s/")
    local file <close> = assert(io.open(paths[i]))
    eq(file:read("a"), letter:rep(40 * 1024))
  end
  assert(paths[1] ~= paths[2])
  program.says { kind = "tool.result", id = "text", output = ("a"):rep(4095) .. ("é"):rep(20000) }
  has(answer("text").output, ("a"):rep(4095) .. "\n\n... [output continues")
  program.says { kind = "tool.result", id = "table", output = { rows = { ("x"):rep(40 * 1024) } } }
  local file <close> = assert(io.open(answer("table").output_path))
  eq(json.decode(file:read("a")), { rows = { ("x"):rep(40 * 1024) } })
  local image = { type = "media", media_type = "image/png", data = ("a"):rep(64 * 1024) }
  program.says { kind = "tool.result", id = "image", output = image }
  eq(answer("image").output, image)
end
