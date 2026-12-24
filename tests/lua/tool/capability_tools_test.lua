-- The way of a call to a file or a command: from the gate or from MAG, through
-- the actions, to a line for the program that does it, and back.
package.path = _repo_root .. "/plugins/tool-gate/lua/?/init.lua;" .. _repo_root .. "/plugins/tool-gate/lua/?.lua;" .. package.path
local tools = require("libs.compositors.tools")
local action = require("nefor.action_protocol")
local new_actions = require("libs.actions.actor").new
local eq, json = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua").eq, nefor.json

-- === One bus, with what is on it ===

local sent, waiting, actors, losses, running
local refused = {} -- the kinds that can't be encoded, as if they had half a character in them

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

nefor.engine.send = function(payload, target)
  local message = json.decode(payload)
  message.payload = payload
  sent[#sent + 1] = message
  waiting[#waiting + 1] = { origin = "step", target = target, payload = payload }
end
nefor.engine.try_send = function(payload)
  nefor.engine.send(payload)
  return true
end
local encode = json.encode
json.encode = function(value)
  if type(value) == "table" and value.body and refused[value.body.kind] then return nil, "not UTF-8" end
  return encode(value)
end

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

-- The actions, the file tools and git, as a composition with these settings.
local actions, basic, files, git
local function empty_bus() sent, waiting, actors, losses, running = {}, {}, {}, {}, false end
local function fresh(options, action_options)
  empty_bus()
  local function lost(peer, message) losses[#losses + 1] = { peer, message } end
  action_options = action_options or {}
  action_options.name, action_options.on_loss = "actions", lost
  actions = new_actions(action_options)
  local settings = { gate = "tool-gate", binary = "/bin/basic-tools", actions = actions, on_capability_lost = lost, max_read_bytes = 12345,
    decide_write = function(args)
      if args.path == "scratch.txt" then return "safe" end
      return "denied", "the destination is not scratch.txt"
    end }
  for key, value in pairs(options or {}) do settings[key] = value end
  basic = tools.basic_actor_spec(settings)
  actors[1] = actions
  files, git = start(basic), start(tools.git_worktree_actor_spec { binary = "/bin/git-worktree", actions = actions })
  says("tool-gate", { kind = "tool-gate.hello" })
  files.says { ready = true }
  git.says { ready = true }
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

for problem, change in pairs {
  ["basic_actor_spec binary"] = function(s) s.binary = nil end,
  ["on_capability_lost must be a function"] = function(s) s.on_capability_lost = "no" end,
  ["max_read_bytes must be a positive integer"] = function(s) s.max_read_bytes = 0 end,
  ["decide_write is not defined"] = function(s) s.decide_write = nil end,
} do
  local settings = { gate = "tool-gate", binary = "/bin/basic-tools", actions = new_actions { name = "actions", on_loss = error },
    max_read_bytes = 1, on_capability_lost = error, decide_write = "safe" }
  change(settings)
  local ok, spec, err = pcall(tools.basic_actor_spec, settings)
  assert(not ok or spec == nil, problem)
  has(ok and err.message or spec, problem)
end

do -- the gate and everyone else hear of the tools once the program is ready
  fresh()
  local file = assert(io.open(_repo_root .. "/tests/lua/tool/fixtures/basic-tools-advertisement.json"))
  eq(last("tool-gate.tools.advertise"), json.decode(file:read("a")))
  file:close()
  eq(basic.command, { "/bin/basic-tools", "--read-file-max-bytes", "12345" })
  eq({ last("basic-tools.hello").kind, last("git-worktree.hello").kind }, { "basic-tools.hello", "git-worktree.hello" })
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
  eq({ losses, answer("before") }, { {}, {} })
  files.says { id = before, output = "text" }
  eq(answer("before").output, "text")
end

-- === Actions, which workflows ask for directly ===

do -- a shell step of a workflow
  fresh()
  local asked, steps = nil, require("nodes.actions")
  local step = steps.new(function(body) asked = body end, "actions")
  step { kind = "graph.node.shell_script", run_id = "run", node_id = "tests", firing_id = "1",
    params = { script = "just test", cwd = "/tree", timeout = NO_TIMEOUT }, context = { scope = "run" } }
  says(steps.name, asked)
  eq({ files.last().operation, files.last().args.script, files.last().args.cwd }, { "shell.script", "just test", "/tree" })
  files.answers { stdout = "ok", stderr = "", termination = { kind = "code", code = 0 } }
  step(last("action.result", asked.id))
  eq({ asked.kind, asked.output.value.stdout }, { "graph.node.done", "ok" })
end

do -- each caller has ids of its own, and only the program that was asked can answer
  fresh()
  local open = { repository = "/r", path = "/p", branch = "b" }
  act("one", "same", "git_worktree_open", open)
  act("one", "same", "git_worktree_open", open)
  eq(git.lines, { { id = git.last().id, operation = "git_worktree_open", args = open } })
  local first = git.last().id
  act("two", "same", "git_worktree_open", open)
  local second = git.last().id
  eq(#git.lines, 2)
  files.says { id = first, output = "wrong program" }
  eq(last("action.result"), {})
  stop("three", "same")
  git.says { id = first, output = { ok = false, error = { kind = "invalid_branch" } } }
  eq({ last("action.result").caller, last("action.result").output.error.kind }, { "one", "invalid_branch" })
  stop("two", "same")
  act("one", "same", "git_worktree_open", open)
  local before = #sent
  for _, late in ipairs { first, second } do git.says { id = late, output = "late" } end
  eq(#sent, before)
  git.answers("new")
  eq(last("action.result").output, "new")
end

do -- a command says what it prints, and can be stopped, once, by who started it
  fresh()
  for _, command in ipairs { { "shell.script", { script = "cat", cwd = "/p", timeout = { present = true, milliseconds = 100 }, stdin = "in" } },
    { "process.exec", { argv = { "cat" }, cwd = "/p", timeout = NO_TIMEOUT, stdin = "in" } } } do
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

do -- wrong arguments reach no program
  fresh()
  for id, case in pairs {
    a = { "git_worktree_open", { repository = "/r", branch = "b" } },
    b = { "shell.script", { cwd = "/p", script = "true", timeout = { present = false, milliseconds = 1 } } },
    c = { "shell.script", { cwd = "/p", script = "true", timeout = 5 } },
    d = { "process.exec", { cwd = "/p", argv = { "ls", false }, timeout = NO_TIMEOUT } },
    e = { "read_file", { path = "x", offset = -1 } }, f = { "read_image", { path = "x", root = "/implicit" } },
    g = { "write_file", { path = "x" } }, h = { "format_disk", {} },
  } do
    act("one", id, case[1], case[2])
    assert(last("action.result", id).error, case[1])
  end
  eq({ files.lines, git.lines }, { {}, {} })
end

do -- the folder's instructions come first, now or later, and the action runs once
  local go
  fresh(nil, { before_dispatch = function(_, proceed) go = proceed end })
  act("mag", "read", "read_file", { path = "x" })
  eq(#files.lines, 0)
  go()
  go()
  eq(#files.lines, 1)
  files.answers("text")
  eq(last("action.result", "read").output, "text")
  act("mag", "stopped", "read_file", { path = "x" })
  stop("mag", "stopped")
  go()
  eq(#files.lines, 1)
end

-- === What can't be published ===

do -- a decision that the bus doesn't take is an error, and nothing runs
  fresh()
  refused = { ["tool.prepared"] = true }
  gate("prepare", "read", "read_file", { path = "x" }, "ReadOnly")
  eq({ answer("read").error_code, files.lines, losses }, { "output_rejected", {}, {} })
  refused = { ["tool.prepared"] = true, ["tool.result"] = true }
  gate("prepare", "again", "read_file", { path = "x" }, "ReadOnly")
  refused = {}
  eq({ files.lines, #losses }, { {}, 1 }, "when not even that can be said, the tools are lost")
end

do -- a command whose output the bus doesn't take is stopped, and its caller hears it
  fresh()
  act("mag", "command", "shell.script", SLEEP)
  local id = files.last().id
  refused = { ["action.stream"] = true }
  files.says { id = id, stream = "stdout", text = "\u{fffd}" }
  refused = {}
  eq(files.last(), { id = id, operation = "capability.cancel" })
  eq({ last("action.result").error_code, losses }, { "output_rejected", {} })
  local before = #sent
  files.says { id = id, output = "late" }
  stop("mag", "command")
  eq({ #sent - 1, #files.lines }, { before, 2 })

  -- With no way left to answer or to stop it, the program is lost. That is said once.
  act("mag", "command", "shell.script", SLEEP)
  id = files.last().id
  refused, files.refuse = { ["action.stream"] = true, ["action.result"] = true }, { code = "invalid_framing", message = "bad line" }
  files.says { id = id, stream = "stdout", text = "x" }
  refused = {}
  files.says { id = id, output = "late" }
  eq({ #losses, losses[1][1] }, { 1, "basic-tools" })
end

do -- a line that nefor can't handle fails its own call, not those around it
  local answers = {}
  local actor = tools.git_worktree_actor_spec { binary = "/bin/git-worktree", actions = { attach_peer = function()
    return { result = function(id, body)
      if body.output == "broken" then error("no such field") end
      answers[#answers + 1] = { id, body.output or body.error }
    end }
  end } }
  for id, output in ipairs { "fine", "broken", "fine too" } do actor.on_stdout(json.encode { id = tostring(id), output = output }) end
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
  eq({ #sent, #losses }, { before + 2, 1 })
  eq({ last("action.result", "next").error, last("action.result", "next").error_code }, { "Action backend is not ready" })
  -- Who asked for a repository can tell that git is gone from a folder that has none.
  act("mag", "waiting", "git_worktree_root", { directory = "/r" })
  actions.process_lost("git-worktree")
  run()
  act("mag", "later", "git_worktree_root", { directory = "/r" })
  for _, asked in ipairs { "waiting", "later" } do eq(last("action.result", asked).error_code, "backend_unavailable") end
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
    from = "node", invocation = { actor_id = "node", capability_id = id } }
  for key, value in pairs(fields or {}) do body[key] = value end
  says("mag", body)
end

do -- they run in MAG's order, also when the folder of a later one is known first
  local known = {}
  fresh { observe_file_dispatch = function(call, done) known[call.body.id] = done end }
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
end

do -- too many at once, or too much, is an error for that one alone
  fresh()
  for i = 1, 128 do execute("read" .. i, "read_file", { path = "x" }) end
  execute("too many", "read_file", { path = "x" })
  has(answer("too many").error, "publication failed")
  execute("nobody", "read_file", { path = "x" }, { subscribed = false })
  eq(#files.lines, 129, "one that nobody waits for takes no place")
  says("mag", { kind = "basic-tools.file.detach", id = "read1" })
  execute("a place", "read_file", { path = "x" })
  eq(#files.lines, 130)

  running = true -- the marks wait on the bus
  files.says { id = files.lines[2].id, output = ("a"):rep(4 * 1024 * 1024 - 140 * 1024) }
  files.says { id = files.lines[3].id, output = ("b"):rep(64 * 1024) }
  running = false
  run()
  assert(answer("read2").output)
  eq({ answer("read3").output, answer("read3").error_code }, { nil, "output_rejected" })
end

do -- MAG is gone: a read is forgotten, a write that waited is given up, and that is no loss of the tools
  local replies = require("libs.compositors.private-tool-replies").new { source = "basic-tools" }
  fresh { private_file_result_transport = replies, prepared_writes = { cwd = "/tree", decide = function() return "safe" end } }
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
  eq({ #files.lines, files.last(), losses }, { 3, { id = "write", operation = "write.discard" }, {} })
end

do -- a read whose answer couldn't reach MAG
  local disconnected, told = 0, 0
  fresh { private_file_result_transport = { bind_source = function() end, reserve = function() end,
    disconnect = function() disconnected = disconnected + 1 end }, on_private_file_reply_lost = function() told = told + 1 end }
  execute("read", "read_file", { path = "x" })
  eq({ disconnected, told, losses, files.lines }, { 1, 1, {}, {} })
end

do -- what MAG is told stays in order, and stops at the first line that it doesn't take
  local module = require("libs.compositors.private-tool-replies")
  local function deliver(refuses, code, ...)
    local marks, told, retired = {}, {}, 0
    local replies = module.new { source = "basic-tools", try_send = function(payload)
      local mark = json.decode(payload)
      mark.private_tool_marker_payload = payload
      marks[mark.body.id] = mark
      return true
    end }
    replies.bind_source(function() retired = retired + 1 end)
    for _, id in ipairs { "a", "b" } do
      assert(replies.publish(replies.reserve(id, "read_file"), { kind = "tool.result", id = id, name = "read_file", output = id }))
    end
    local function tells(name)
      if name == refuses then return nil, { code = code, message = "refused" } end
      told[#told + 1] = name
      return true
    end
    local egress = module.mag_egress { transport = replies,
      ordinary = function(messages)
        for _, message in ipairs(messages) do
          local ok, err = tells(message.body.kind)
          if not ok then return ok, err end
        end
        return true
      end,
      deliver = function(_, line) return tells(json.decode(line).body.output or "an error") end }
    local messages = {}
    for i, name in ipairs { ... } do messages[i] = marks[name] or { body = { kind = name } } end
    local ok = egress(messages)
    assert(replies.reserve("later", "read_file"), "until its process is lost, MAG may still be told")
    eq(retired, 0)
    replies.disconnect()
    replies.disconnect()
    eq(retired, 1)
    return { ok or false, table.concat(told, " ") }
  end
  eq(deliver(nil, nil, "x", "a", "y", "b"), { true, "x a y b" })
  eq(deliver("x", "writer_closed", "x", "a"), { false, "" })
  eq(deliver("a", "unavailable", "x", "a", "b"), { false, "x" })
  eq(deliver("a", "invalid_framing", "a", "b"), { true, "an error b" })
end

-- === Writes that a person or a rule allows ===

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

do -- it reads what concerns it, in order, with who said it; its lines are published under its name
  empty_bus()
  local program = start(assert(tools.gate_spec("tool-gate", {}, { instruction_cwd = "/repo", instruction_actions = "actions" })))
  program.says { ready = true }
  program.says { kind = "tool-gate.mode_changed", mode = "safe" }
  for i, kind in ipairs { "tool-gate.hello", "tool-gate.mode_changed" } do
    eq({ sent[i].from, sent[i].body.kind }, { "tool-gate", kind })
  end
  says("basic-tools", { kind = "tool-gate.tools.advertise", source = "basic-tools", tools = { { name = "broken", display = {} } } })
  has(json.encode(sent[#sent].body), "Invalid display for broken")
  eq(program.lines, {})

  local warn, warnings = nefor.log.warn, {}
  nefor.log.warn = function(message) warnings[#warnings + 1] = message end
  says("nefor-tui", { kind = "tool.permission_response", id = "one", decision = "deny" })
  says("tool-gate", { kind = "tool.permission_response", id = "own", decision = "approve" })
  says("mag", { kind = "basic-tools.file.detach", id = "none of its business" })
  program.refuse = { code = "invalid_framing", message = "bad line" }
  says("basic-tools", { kind = "tool.prepared", id = "lost" })
  eq(warnings, { "tool-gate: delivery refused" })
  nefor.log.warn = warn
  says("mag", { kind = "tool-gate.tool.invoke", id = "refused", name = "read_file", args = { path = "x" } })
  program.refuse = nil
  eq(answer("refused").error, "Tool gate invocation refused: bad line")
  says("mag", { kind = "tool-gate.tool.invoke", id = "two", name = "read_file", args = { path = "x" } })
  eq(answer("two"), {})
  eq({ #program.lines, program.lines[1], program.lines[2].body.id },
    { 2, { from = "nefor-tui", body = { kind = "tool.permission_response", id = "one", decision = "deny" } }, "two" })
end

-- A gate that reads this folder, an MAG run of the lead's, and a tool that takes a path.
local function lead_with_gate(options)
  options.instruction_cwd = nefor.fs.data_root() .. "/repo"
  assert(nefor.fs.mkdir_p(options.instruction_cwd).ok)
  local file <close> = assert(io.open(options.instruction_cwd .. "/AGENTS.md", "w"))
  file:write("Write tests.")
  local actor = assert(tools.gate_spec("tool-gate", {}, options))
  actor.read_old(options.saved or {})
  local program = start(actor)
  if options.starts then says("sessions", { kind = "sessions.session_start", session_id = "s", producer_id = "p" }) end
  says("mag", { kind = "mag.run_started", run_id = "lead", run_name = "lead", session_id = "s", scope = "probe", principal = "lead" })
  says("reader", { kind = "tool-gate.tools.advertise", source = "reader", tools = { { name = "read_file",
    context = { folders = { { from = "file_path", arg = "path" } } }, display = require("nefor.tool_display").generic("read") } } })
  local function reads(id)
    says("mag", { kind = "tool-gate.tool.invoke", id = "probe/" .. id, from = "lead.run-tool", name = "read_file",
      args = { path = options.instruction_cwd .. "/a.lua" }, invocation = { session_id = "s", run_id = "lead", run_scope = "probe",
        actor_id = "lead.run-tool", capability_id = "probe/" .. id, principal = "lead" } })
  end
  return program, reads, actor
end

do -- an agent hears once in a session which instructions a folder has, also when the session is opened again
  local function hears(saved)
    empty_bus()
    local program, reads = lead_with_gate { session_id = saved and "s", saved = saved, starts = not saved }
    reads("one")
    reads("two")
    eq({ program.lines[2].body.id, program.lines[3].body.id }, { "probe/one", "probe/two" })
    local notices, rows = {}, {}
    for i, message in ipairs(sent) do
      rows[i] = { origin = "step", payload = message.payload }
      if message.body.kind == "chat.instruction.notice" then notices[#notices + 1] = message.body.text end
    end
    return notices, rows
  end
  local notices, rows = hears()
  eq(#notices, 1)
  has(notices[1], "- AGENTS.md")
  eq((hears(rows)), {})
end

do -- a call waits until git says which repository its folder is in, and what comes after it waits too
  fresh()
  local program, reads, actor = lead_with_gate { session_id = "s", instruction_actions = "actions" }
  local function forwarded()
    local out = {}
    for i, line in ipairs(program.lines) do out[i] = line.body.kind:gsub("^tool%-gate%.", "") end
    return out
  end
  program.lines = {}
  reads("one")
  says("nefor-tui", { kind = "tool-gate.set_mode", mode = "safe" })
  eq({ forwarded(), last("chat.instruction.notice") }, { {}, {} })
  local folder = nefor.fs.data_root() .. "/repo"
  eq({ git.last().operation, git.last().args.directory }, { "git_worktree_root", folder })
  git.answers { ok = true, root = folder }
  eq(forwarded(), { "tool.invoke", "set_mode" })
  has(last("chat.instruction.notice").text, "- AGENTS.md")

  local scope
  actor.resolve_instruction_scope(folder, nil, folder, function(found) scope = found end)
  run()
  git.answers { ok = true, root = "/elsewhere" }
  eq({ scope.root, scope.scope }, { "/elsewhere", "git_repo" })
end
