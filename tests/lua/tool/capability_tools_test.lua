-- basic-tools and git-worktree tool definitions and their capability wrapper.
-- Driven by executor/tests/capability_tools_lua_test.rs.

local json = nefor.json
local json_data = require("nefor.json_copy")

local function eq(actual, expected, label)
  if actual ~= expected then
    error(string.format("%s:\n  expected %s\n  got      %s", label,
      tostring(expected), tostring(actual)), 2)
  end
end

-- Structural JSON equality, including the array/object distinction.
local function same(a, b, path)
  path = path or "$"
  if type(a) ~= "table" or type(b) ~= "table" then
    if a ~= b then error(path .. ": " .. tostring(a) .. " ~= " .. tostring(b), 2) end
    return
  end
  local a_array = json_data.is_array(a) or (next(a) ~= nil and #a > 0)
  local b_array = json_data.is_array(b) or (next(b) ~= nil and #b > 0)
  if a_array ~= b_array then error(path .. ": array/object mismatch", 2) end
  for key, value in pairs(a) do
    if b[key] == nil then error(path .. "." .. tostring(key) .. ": unexpected", 2) end
    same(value, b[key], path .. "." .. tostring(key))
  end
  for key in pairs(b) do
    if a[key] == nil then error(path .. "." .. tostring(key) .. ": missing", 2) end
  end
end

local function read_fixture(name)
  local file = assert(io.open(TOOL_FIXTURES .. "/" .. name, "r"))
  local text = file:read("a")
  file:close()
  return json.decode(text)
end

local sent, delivered = {}, {}
nefor.engine = {
  now = function() return 0 end,
  send = function(payload) sent[#sent + 1] = json.decode(payload) end,
  deliver = function(target, payload)
    delivered[#delivered + 1] = { target = target, envelope = json.decode(payload) }
    return true
  end,
}

local tools = require("libs.compositors.tools")

local function last_sent(kind, id)
  for index = #sent, 1, -1 do
    local body = sent[index].body
    if body.kind == kind and (id == nil or body.id == id) then return body, sent[index].from end
  end
end

local function raw(from, body)
  return { origin = "step", payload = json.encode { type = "event", from = from, body = body } }
end

-- The gate learns a plugin's tools once both have announced themselves.
local function hello(spec)
  spec.receive_msg(raw("tool-gate", { kind = "tool-gate.hello" }))
  spec.from_plugin_lines({ '{"ready":true}' })
  return json.decode(json.encode(last_sent("tool-gate.tools.advertise")))
end

local function routed(spec, body, before_attachment)
  spec.receive_msg(raw("tool-gate", body), before_attachment)
end

local function invoke(spec, id, name, args)
  routed(spec, { kind = spec.name .. ".tool.invoke", id = id, name = name, args = args })
end

local function native_id()
  return delivered[#delivered].envelope.id
end

-- An Actions backend over JSON lines, attached as the tool compositors do.
local function lines_backend(actor, peer)
  local backend = actor.attach_peer(peer, {
    invoke = function(id, operation, args)
      return nefor.engine.deliver(peer, json.encode { id = id, operation = operation, args = args })
    end,
    cancel = function(id)
      return nefor.engine.deliver(peer, json.encode { id = id, operation = "capability.cancel" })
    end,
  })
  backend.ready()
  return backend
end

-- Advertisements equal the previous Rust-owned advertisements.
local losses = {}
local actions = require("libs.actions.actor").new { name = "actions", on_loss = function(peer, message)
  losses[#losses + 1] = { peer = peer, message = message }
end }
local action = require("nefor.action_protocol")
local basic = tools.basic_actor_spec {
  gate = "tool-gate", binary = "/bin/basic-tools", actions = actions,
  on_capability_lost = function(peer, message)
    losses[#losses + 1] = { peer = peer, message = message }
  end,
  max_read_bytes = 12345,
  decide_write = function(args)
    if args.path == "scratch.txt" then return "safe" end
    return "denied", "the destination is not scratch.txt"
  end,
}
local missing_spec, missing_err = tools.basic_actor_spec { max_read_bytes = 1 }
eq(missing_spec, nil, "missing binary returns no capability spec")
eq(missing_err.code, "invalid_setting", "missing binary returns a settings error")
do
  local classify = function() return "safe" end
  local ok, err = pcall(tools.basic_actor_spec, { gate = "tool-gate", binary = "/bin/basic-tools", actions = actions, max_read_bytes = 1, classify_command = classify, classify_argv = classify, on_capability_lost = function() end })
  eq(ok, false, "write_file's Default decision must be chosen by the composition")
  assert(tostring(err):find("decide_write is not defined", 1, true), tostring(err))
end
for _, case in ipairs({
  { build = tools.basic_actor_spec, opts = { gate = "tool-gate", binary = "/bin/basic-tools", actions = actions, max_read_bytes = 1 } },
}) do
  for _, value in ipairs({ false, "not a callback" }) do
    case.opts.on_capability_lost = value or nil
    local spec, err = case.build(case.opts)
    eq(spec, nil, "required loss callback returns no spec")
    eq(err.code, "invalid_setting")
    assert(err.message:find("on_capability_lost", 1, true))
  end
end
eq(basic.name, "basic-tools", "actor keeps the basic-tools source name")
eq(table.concat(basic.command, " "), "/bin/basic-tools --read-file-max-bytes 12345",
  "binary receives the read cap and no gate flag")
same(hello(basic), read_fixture("basic-tools-advertisement.json"))
eq(last_sent("basic-tools.hello").kind, "basic-tools.hello", "ready basic-tools plugin is announced on the bus")
local worktree = tools.git_worktree_actor_spec {
  binary = "/bin/git-worktree", actions = actions,
}
eq(table.concat(worktree.command, " "), "/bin/git-worktree", "git-worktree has no gate flag")
eq(worktree.to_plugin, nil, "worktree backend reads no bus traffic, so it never advertises tools")

-- Both plugins reply with their own JSON lines.
local function worktree_reply(id, output)
  worktree.from_plugin_lines({ json.encode({ id = id, output = output }) })
end
local function basic_reply(line)
  basic.from_plugin_lines({ json.encode(line) })
end

-- Deliver the mock bus in append order, with production handlers on both sides.
local position = #sent
local pumping
local function pump()
  if pumping then return end
  pumping = true
  while position < #sent do
    position = position + 1
    local env = { origin = "step", payload = json.encode(sent[position]) }
    actions.receive_msg(env)
    basic.receive_msg(env)
  end
  pumping = false
end
for _, spec in ipairs({ basic, worktree }) do
  for _, key in ipairs({ "receive_msg", "from_plugin_lines" }) do
    local handler = spec[key]
    spec[key] = function(...)
      handler(...)
      pump()
    end
  end
end
worktree.from_plugin_lines({ '{"ready":true}' })
eq(last_sent("git-worktree.hello").kind, "git-worktree.hello", "ready worktree plugin is announced on the bus")

-- Seeded (historical) invocations and pre-attachment invocations are inert.
local before = #sent
local seeded = raw("tool-gate", { kind = "basic-tools.tool.invoke", id = "seeded", name = "read_file", args = { path = "x" } })
seeded.historical = true
basic.receive_msg(seeded)
routed(basic, { kind = "basic-tools.tool.invoke", id = "pre-attach", name = "read_file", args = { path = "x" } }, true)
eq(#sent, before, "seeded traffic emits nothing")
eq(#delivered, 0, "seeded traffic delivers nothing")

-- Invalid arguments are rejected in Lua before any capability request.
invoke(basic, "bad-1", "read_file", { path = "x", max_bytes = 20000 })
eq(last_sent("tool.result", "bad-1").error,
  "read_file: argument `max_bytes` must be at most 12345, got 20000", "configured cap enforced in Lua")
invoke(basic, "bad-2", "write_file", { path = "x", new_string = "y", mode = "append" })
eq(last_sent("tool.result", "bad-2").error,
  "write_file: unknown argument `mode`; accepted arguments: path, new_string, cwd, old_string",
  "closed schema rejects unknown arguments")
invoke(basic, "bad-3", "read_image", { path = "x", extra = 1 })
eq(last_sent("tool.result", "bad-3").error,
  "read_image: unknown argument `extra`; accepted arguments: path, cwd",
  "schemas without additionalProperties are closed too")
eq(#delivered, 0, "no invalid invocation reaches a capability")

-- Valid invocations become capability requests; results settle the call.
invoke(basic, "gate-1", "read_file", { path = "README.md", offset = 2 })
local request = delivered[#delivered]
eq(request.target, "basic-tools", "capability request delivered to the binary")
assert(request.envelope.id ~= "gate-1", "native id is private")
eq(request.envelope.operation, "read_file", "operation name")
eq(#delivered, 1, "exactly one native execution for read_file")
eq(request.envelope.args.offset, 2, "validated arguments forwarded")
basic_reply { id = native_id(), output = "text" }
local result, from = last_sent("tool.result", "gate-1")
eq(result.output, "text", "capability output becomes tool output")
eq(from, "basic-tools", "result emitted as the source")

invoke(basic, "gate-2", "write_file", { path = "x", new_string = "" })
basic_reply { id = native_id(), error = "io error" }
eq(last_sent("tool.result", "gate-2").error, "io error", "capability error becomes tool error")

-- Cancelling a routed write detaches the public waiter, not the native write.
do
  invoke(basic, "cancel-write", "write_file", { path = "scratch.txt", new_string = "changed" })
  local id = native_id()
  local request_id = assert(last_sent(action.request.kind)).id
  local dispatched = #delivered
  routed(basic, { kind = "basic-tools.tool.cancel", id = "cancel-write" })
  assert(last_sent(action.cancel.kind, request_id), "routed file cancel reaches the action owner")
  eq(#delivered, dispatched, "no attempt to cancel the native write")
  basic_reply { id = id, output = "written" }
  eq(last_sent(action.result.kind, request_id), nil, "detached write emits no action result")
  eq(last_sent("tool.result", "cancel-write"), nil, "late completion cannot reach the gate")
end

-- Admission fails at the checked native send. Only the public tool id may
-- settle the gate call, even if a stale native response arrives afterwards.
do
  local start = #sent
  local deliver = nefor.engine.deliver
  local rejected
  nefor.engine.deliver = function(_, payload)
    rejected = json.decode(payload)
    return nil, { code = "invalid_framing", message = "bad request line" }
  end
  invoke(basic, "public-admission", "read_file", { path = "README.md" })
  nefor.engine.deliver = deliver
  eq(rejected.operation, "read_file", "checked native admission attempted")
  assert(rejected.id ~= "public-admission")
  basic_reply { id = rejected.id, output = "late" }
  local count = 0
  for i = start + 1, #sent do
    local body = sent[i].body
    if body.kind == "tool.result" then
      eq(body.id, "public-admission", "gate sees only the original public correlation")
      assert(body.error:find("bad request line", 1, true))
      count = count + 1
    end
  end
  eq(count, 1, "native admission failure settles one public call")
end

local function direct(body)
  body.executor = actions.name
  actions.receive_msg(raw("mag", body))
  pump()
end

-- A MAG shell step asks the same executor for its action.
do
  local output = {}
  local steps = require("runtime.mag-actions")
  local receive = steps.new(function(body) output[#output + 1] = body end, actions.name)
  receive { kind = "graph.node.shell_script", run_id = "run", node_id = "shell-node", firing_id = "1",
    params = { script = "printf fixture", cwd = "/explicit", timeout = { present = false, milliseconds = 0 } },
    context = { scope = "run-scope" } }
  local shell_action = output[#output]
  eq(shell_action.kind, action.request.kind, "the step asks for an action")
  local shell_before = #delivered
  actions.receive_msg(raw(steps.name, shell_action))
  pump()
  eq(#delivered, shell_before + 1, "exactly one native execution")
  local command = delivered[#delivered]
  eq(command.target, request.target, "shell and read_file share the native endpoint")
  eq(command.envelope.operation, "shell.script", "typed native request")
  eq(command.envelope.args.cwd, "/explicit", "the node's explicit cwd is preserved")
  eq(command.envelope.workflow_node, nil, "native executor does not know the caller kind")
  basic_reply { id = native_id(), output = { stdout = "fixture", stderr = "", termination = { kind = "code", code = 0 } } }
  receive(assert(last_sent("action.result", shell_action.id)))
  eq(output[#output].kind, "graph.node.done", "the native result settles the shell step")
  eq(output[#output].output.value.stdout, "fixture", "typed shell result retained")
end

-- Scope duplicate suppression and cancellation to the originating caller.
do
  local function caller_request(caller, id, operation, args)
    return raw(caller, action.request { executor = actions.name, id = id, operation = operation, args = args })
  end
  local function cancel(caller, id)
    actions.receive_msg(raw(caller, action.cancel { executor = actions.name, id = id }))
  end
  local dup_before = #delivered
  local open = caller_request("first", "shared", "git_worktree_open", { repository = "/r", path = "/p", branch = "" })
  local seeded_open = raw("first", action.request { executor = actions.name, id = "shared",
    operation = "git_worktree_open", args = { repository = "/r", path = "/p", branch = "" } })
  seeded_open.historical = true
  actions.receive_msg(seeded_open)
  actions.receive_msg(open, true)
  eq(#delivered, dup_before, "historical worktree requests are inert")
  actions.receive_msg(open)
  local first = native_id()
  actions.receive_msg(open)
  eq(#delivered, dup_before + 1, "same caller cannot replace an outstanding request")
  actions.receive_msg(caller_request("second", "shared", "git_worktree_open", { repository = "", path = "", branch = "b" }))
  local second = native_id()
  assert(first ~= second)
  eq(#delivered, dup_before + 2, "independent caller using same id is dispatched")
  eq(delivered[#delivered].target, "git-worktree", "worktree backend remains distinct")
  basic_reply { id = first, output = "wrong peer" }
  eq(last_sent(action.result.kind, "shared"), nil, "unrelated backend cannot settle the action")
  cancel("unrelated", "shared")
  worktree_reply(first, { ok = false, error = { kind = "invalid_branch" } })
  eq(last_sent(action.result.kind, "shared").caller, "first", "result identifies the caller")
  eq(last_sent(action.result.kind, "shared").output.error.kind, "invalid_branch", "typed Git error is preserved")
  cancel("second", "shared")
  actions.receive_msg(open)
  local reused = native_id()
  assert(reused ~= first and reused ~= second)
  local count = #sent
  for _, late in ipairs({ first, second }) do
    worktree_reply(late, "late")
  end
  eq(#sent, count, "late replies cannot settle a reused id")
  worktree_reply(reused, "new")
  eq(last_sent(action.result.kind, "shared").output, "new", "reuse after settlement works")

  local timeout = { present = true, milliseconds = 100 }
  for _, process in ipairs({
    { "shell.script", { cwd = "/p", script = "cat", timeout = timeout, stdin = "shell input" } },
    { "process.exec", { cwd = "/p", argv = { "cat" }, timeout = timeout, stdin = "argv input" } },
  }) do
    local process_before = #delivered
    actions.receive_msg(caller_request("first", "process", process[1], process[2]))
    eq(#delivered, process_before + 1, "direct invocation uses the process backend")
    eq(delivered[#delivered].envelope.args.stdin, process[2].stdin, "optional stdin survives validation")
    local id = native_id()
    cancel("second", "process")
    eq(#delivered, process_before + 1, "wrong caller cannot cancel")
    cancel("first", "process")
    cancel("first", "process")
    eq(#delivered, process_before + 2, "duplicate cancel sends one native cancel")
    eq(native_id(), id, "process cancel uses the native correlation")
    basic_reply { id = id, error = "cancelled" }
    eq(last_sent(action.result.kind, "process"), nil, "late process result cannot settle detached waiter")
  end

  for _, operation in ipairs({
    { function(id) basic_reply { id = id, output = "late" } end,
      "write_file", { path = "fixture", new_string = "value" } },
    { function(id) worktree_reply(id, "late") end,
      "git_worktree_open", { repository = "/r", path = "/p", branch = "b" } },
  }) do
    local late_reply = operation[1]
    local detach_before = #delivered
    direct(action.request { id = "detach", operation = operation[2], args = operation[3] })
    local id = native_id()
    direct(action.cancel { id = "detach" })
    eq(#delivered, detach_before + 1, "file/Git detachment never sends a native cancel")
    local detach_count = #sent
    late_reply(id)
    eq(#sent, detach_count, "file/Git cancellation drops correlation at the actor")
    eq(last_sent(action.result.kind, "detach"), nil, "no action settlement for a detached result")
  end

  dup_before = #delivered
  for index, invalid in ipairs({
    { "git_worktree_open", { repository = "/r", branch = "b" } },
    { "shell.script", { cwd = "/p", script = "true", timeout = { present = false, milliseconds = 1 } } },
    { "process.exec", { cwd = "/p", argv = { "ls", false }, timeout = { present = false, milliseconds = 0 } } },
    { "read_file", { path = "x", offset = -1 } },
    { "read_image", { path = "x", root = "/implicit" } },
    { "write_file", { path = "x" } },
  }) do
    local id = "bad-action-" .. index
    actions.receive_msg(caller_request("first", id, invalid[1], invalid[2]))
    assert(last_sent(action.result.kind, id).error)
  end
  eq(#delivered, dup_before, "malformed actions never dispatch")

  local image = { media_type = "image/png", filename = "fixture.png", data = "YQ==" }
  invoke(basic, "image", "read_image", { path = "fixture.png" })
  basic_reply { id = native_id(), output = image }
  same(last_sent("tool.result", "image").output, image)
end

-- Definition-time permission and mandatory decision checks.
do
  local tool = require("libs.tool")
  eq(basic.source.get("read_file").permission, "ReadOnly", "read_file permission")
  eq(basic.source.get("write_file").permission, "Default", "write_file permission")
  for _, case in ipairs({
    { { name = "invalid", permission = "typo" }, "valid permission" },
    { { name = "invalid", permission = "ReadOnly" }, "decide(arguments)" },
  }) do
    local ok, err = pcall(tool.define_action, case[1], function() end)
    eq(ok, false, "invalid action definition refused")
    assert(tostring(err):find(case[2], 1, true), tostring(err))
  end
end

-- Process streams map to action.stream; cancellation reaches the capability.
direct(action.request { id = "process-stream", operation = "shell.script", args = { script = "sleep 9", cwd = ".",
  timeout = { present = false, milliseconds = 0 } } })
basic_reply { id = native_id(), stream = "stdout", text = "partial", skipped_bytes = 17 }
local process_id = native_id()
local stream = last_sent(action.stream.kind, "process-stream")
eq(stream.text, "partial", "capability stream becomes action.stream")
eq(stream.stream, "stdout", "stream channel preserved")
eq(stream.skipped_bytes, 17, "preview byte loss survives the capability wrapper")
direct(action.cancel { id = "process-stream" })
local cancel = delivered[#delivered].envelope
eq(cancel.operation, "capability.cancel", "cancel delivered to the binary")
eq(cancel.id, process_id, "cancel names the native invocation")
local count = #sent
basic_reply { id = native_id(), error = "cancelled" }
eq(#sent, count, "a cancelled invocation's late result is dropped")

-- git-worktree structured output passes through unchanged.
direct(action.request { id = "git-open", operation = "git_worktree_open",
  args = { repository = "/r", path = "/p", branch = "b" } })
same(delivered[#delivered].envelope, { id = native_id(), operation = "git_worktree_open",
  args = { repository = "/r", path = "/p", branch = "b" } })
worktree_reply(native_id(), { ok = false, error = { kind = "git-failed" } })
eq(last_sent(action.result.kind, "git-open").output.error.kind, "git-failed", "structured output preserved")

-- What each tool says a call means under each approval policy. The gate asks
-- with a prepare request; nothing reaches the capability while it decides.
do
  local function prepare(spec, id, name, args, policy)
    routed(spec, {
      kind = spec.name .. ".tool.prepare", id = id, name = name, args = args, approval_policy = policy,
    })
    local prepared = last_sent("tool.prepared", id)
    assert(prepared, name .. " answers the prepare request under " .. policy)
    return prepared.decision, prepared.reason
  end
  local delivered_before = #delivered
  local sequence = 0
  local function check(spec, name, args, policy, decision, reason)
    sequence = sequence + 1
    local got, why = prepare(spec, "decide-" .. sequence, name, args, policy)
    eq(got, decision, name .. " under " .. policy)
    eq(why, reason, name .. " under " .. policy .. " gives its reason")
  end
  -- Reading tools: safe for every caller, by their own definition.
  for _, name in ipairs({ "read_file", "read_image" }) do
    check(basic, name, { path = "x" }, "ReadOnly", "safe", nil)
    check(basic, name, { path = "x" }, "Default", "safe", nil)
  end
  -- Writing tools: denied for a ReadOnly caller, with the reason.
  check(basic, "write_file", { path = "x", new_string = "" }, "ReadOnly", "denied", "it writes a file")
  -- For a Default caller the worktree tools mean what this composition chose.
  -- write_file under Default is the composition's write decision.
  check(basic, "write_file", { path = "x", new_string = "" }, "Default", "denied",
    "the destination is not scratch.txt")
  check(basic, "write_file", { path = "scratch.txt", new_string = "" }, "Default", "safe", nil)
  check(basic, "write_file", { path = "scratch.txt", new_string = "" }, "ReadOnly", "denied", "it writes a file")
  eq(#delivered, delivered_before, "deciding sends nothing to a capability")

  -- A prepared call that is then invoked runs on the same id.
  prepare(basic, "prepared-run", "read_file", { path = "README.md" }, "ReadOnly")
  eq(#delivered, delivered_before, "still nothing before the invoke")
  routed(basic, {
    kind = "basic-tools.tool.invoke", id = "prepared-run", name = "read_file",
    args = { path = "README.md" }, approval_policy = "ReadOnly",
  })
  eq(delivered[#delivered].envelope.operation, "read_file", "the invoke reaches the capability")
  basic_reply { id = native_id(), output = "text" }
  -- Cancelling a prepared call that never ran sends no capability cancel.
  prepare(basic, "prepared-dropped", "read_file", { path = "x" }, "Default")
  -- A prepare request that names no policy is an error, not a Default caller.
  routed(basic, {
    kind = "basic-tools.tool.prepare", id = "no-policy", name = "read_file", args = { path = "x" },
  })
  eq(last_sent("tool.prepared", "no-policy"), nil, "nothing is decided without a policy")
  eq(last_sent("tool.result", "no-policy").error,
    "read_file: this call could not be decided: no approval policy `nil`; the caller must state one of ReadOnly, Default",
    "the caller is told what is missing")
  local before_cancel = #delivered
  routed(basic, {
    kind = "basic-tools.tool.cancel", id = "prepared-dropped",
  })
  eq(#delivered, before_cancel, "a call that never executed has nothing to cancel in the binary")
end

-- Ordered writes use distinct ids for the source assessment and MAG execution.
do
  local decision = "unsure"
  local ordered_actions = require("libs.actions.actor").new { name = "ordered-actions", on_loss = error }
  local ordered = assert(tools.basic_actor_spec {
    gate = "tool-gate", binary = "/bin/basic-tools", actions = ordered_actions,
    max_read_bytes = 1024, on_capability_lost = function(_, message) error(message) end,
    prepared_writes = { cwd = "/fixture", decide = function(resolved)
      eq(resolved, "/fixture/ordered.txt", "Default decides on the prepared destination")
      return decision, "fixture review"
    end },
  })
  local function ingress(line)
    ordered.from_plugin_lines { json.encode(line) }
  end
  ingress { ready = true }

  local function prepare(id, policy)
    routed(ordered, { kind = "basic-tools.tool.prepare", id = id, file_approval_id = id .. "-outer",
      name = "write_file", approval_policy = policy, args = { path = "ordered.txt", new_string = "original" } })
  end
  local function prepared(id)
    ingress { id = id, output = { handle = "handle-" .. id, resolved = "/fixture/ordered.txt" } }
  end
  local function terminal(id)
    routed(ordered, { kind = "tool.result", id = id .. "-outer", error = "canceled or denied" })
  end
  local function allow(id)
    routed(ordered, { kind = "tool.file_allowed", id = id .. "-outer" })
  end
  local function execute(id, sequence, subscribed, preparation_id)
    local outer = id .. "-outer"
    ordered.receive_msg(raw("mag", { kind = "basic-tools.file.execute", id = outer, sequence = sequence,
      subscribed = subscribed, name = "write_file", from = "node", preparation_id = preparation_id or id,
      invocation = { actor_id = "node", capability_id = outer },
      args = { path = "ordered.txt", new_string = "approved edit" } }))
  end
  local function native(operation, id, label)
    local line = delivered[#delivered].envelope
    eq(line.operation, "write." .. operation, label)
    eq(line.id, id, label .. " uses the assessment id")
    return line
  end

  local gate_before = #delivered
  local original_prepare = ordered.source.prepare
  local watched = setmetatable({}, { __mode = "v" })
  ordered.source.prepare = function(body)
    watched.args = body.args
    return original_prepare(body)
  end
  prepare("readonly", "ReadOnly")
  ordered.source.prepare = original_prepare
  eq(last_sent("tool.prepared", "readonly").decision, "denied", "ReadOnly denies synchronously")
  eq(#delivered, gate_before, "synchronous denial sends no native preparation")
  -- The gate sends only the outer terminal, not a cancel of this assessment.
  collectgarbage("collect")
  eq(watched.args, nil, "synchronous denial releases assessment args before the gate terminal")
  eq(ordered.source.cancel { id = "readonly" }, nil, "synchronous denial leaves no source call")
  terminal("readonly")
  local emitted = #sent
  prepared("readonly")
  eq(#sent, emitted, "late preparation cannot reopen a denied assessment")
  allow("readonly")
  execute("readonly", 1, true)
  eq(last_sent("tool.result", "readonly-outer").error, "Approved write preparation unavailable",
    "late dispatch cannot acquire a denied write")
  eq(#delivered, gate_before, "denial and late events send no native work")

  gate_before = #delivered
  prepare("cancel-first", "Default")
  eq(#delivered, gate_before + 1, "Default starts exactly one native preparation")
  native("prepare", "cancel-first", "Default starts native preparation")
  eq(last_sent("tool.prepared", "cancel-first"), nil, "Default waits for native preparation")
  terminal("cancel-first")
  eq(#delivered, gate_before + 2, "cancel-first delivers exactly one discard")
  native("discard", "cancel-first", "cancel-first releases native preparation")
  eq(ordered.source.cancel { id = "cancel-first" }, nil, "cancel-first releases the source call")
  prepared("cancel-first")
  eq(last_sent("tool.prepared", "cancel-first"), nil, "late preparation after cancel is inert")

  gate_before = #delivered
  prepare("allow-first", "Default")
  prepared("allow-first")
  eq(last_sent("tool.prepared", "allow-first").decision, "unsure", "Default publishes the deferred decision")
  allow("allow-first")
  terminal("allow-first")
  execute("allow-first", 2, false)
  eq(#delivered, gate_before + 2, "detached allow-first sends only prepare and execute")
  local write = native("execute", "allow-first", "detached allow-first still dispatches")
  eq(write.handle, "handle-allow-first", "execution uses the authorized native handle")
  eq(write.args.new_string, "approved edit", "execution uses approved args")
  eq(ordered.source.cancel { id = "allow-first" }, nil, "execute releases the source assessment")
  emitted = #sent
  ingress { id = "allow-first", output = "written" }
  eq(#sent, emitted, "detached write does not publish a result to the former subscriber")

  before = #delivered
  prepare("mismatched", "Default")
  prepared("mismatched")
  allow("mismatched")
  execute("mismatched", 3, true, "allow-first")
  eq(last_sent("tool.result", "mismatched-outer").error, "Approved write preparation unavailable",
    "a MAG dispatch cannot substitute another assessment")
  eq(#delivered, before + 2, "mismatch only prepares and discards")
  native("discard", "mismatched", "mismatch releases the unconsumed preparation")
  emitted = #sent
  ingress { id = "mismatched", output = "stale" }
  eq(#sent, emitted, "a result without execution is inert")

  decision = "invalid"
  prepare("bad-decision", "Default")
  prepared("bad-decision")
  assert(last_sent("tool.result", "bad-decision").error:find("decision is invalid", 1, true))
  eq(last_sent("tool.prepared", "bad-decision"), nil, "invalid decision cannot authorize a write")
  native("discard", "bad-decision", "failed decision releases the prepared handle")
  local after_discard = #delivered
  allow("bad-decision")
  execute("bad-decision", 4, true)
  eq(#delivered, after_discard, "late allow cannot dispatch the failed assessment")
end

local send = nefor.engine.send
nefor.engine.send = function(payload)
  if json.decode(payload).body.kind == "tool.prepared" then error("invalid_framing") end
  return send(payload)
end
local before_prepare = #delivered
routed(basic, { kind = "basic-tools.tool.prepare", id = "rejected-prepare", name = "read_file",
  args = { path = "x" }, approval_policy = "ReadOnly" })
eq(last_sent("tool.prepared", "rejected-prepare"), nil, "rejected prepare did not publish")
eq(last_sent("tool.result", "rejected-prepare").error_code, "output_rejected", "prepare has a checked terminal fallback")
eq(#delivered, before_prepare, "no native execution on rejected prepare")
do
  local before_losses = #losses
  nefor.engine.send = function(payload)
    local kind = json.decode(payload).body.kind
    if kind == "tool.prepared" or kind == "tool.result" then error("invalid_framing") end
    return send(payload)
  end
  routed(basic, { kind = "basic-tools.tool.prepare", id = "unanswerable-prepare", name = "read_file",
    args = { path = "x" }, approval_policy = "ReadOnly" })
  eq(#losses, before_losses + 1, "a prepare that cannot be answered at all is a lost capability")
  eq(#delivered, before_prepare, "and runs nothing")
end
nefor.engine.send = send

nefor.engine.send = function(payload)
  local body = json.decode(payload).body
  if body.kind == action.stream.kind then error("invalid_framing") end
  return send(payload)
end
direct(action.request { id = "rejected-stream", operation = "shell.script", args = { script = "sleep 9", cwd = ".",
  timeout = { present = false, milliseconds = 0 } } })
basic_reply { id = native_id(), stream = "stdout", text = "rejected" }
eq(delivered[#delivered].envelope.operation, "capability.cancel", "rejection cancels owned process")
eq(last_sent(action.result.kind, "rejected-stream").error_code, "output_rejected", "bounded owner failure")
local cancels = #delivered
direct(action.cancel { id = "rejected-stream" })
eq(#delivered, cancels, "stream failure releases invocation ownership")
local settled_count = #sent
basic_reply { id = native_id(), output = "late" }
eq(#sent, settled_count, "no duplicate terminal")
nefor.engine.send = send

local deliver = nefor.engine.deliver
do
  local before_losses = #losses
  invoke(basic, "accepted-invoke", "read_file", { path = "x" })
  local accepted = native_id()
  local rejected
  nefor.engine.deliver = function(_, payload)
    rejected = json.decode(payload).id
    return nil, { code = "unavailable", message = "write refused" }
  end
  invoke(basic, "rejected-invoke", "read_file", { path = "y" })
  nefor.engine.deliver = deliver
  assert(last_sent("tool.result", "rejected-invoke").error:find("write refused", 1, true))
  eq(#losses, before_losses, "one refused invocation is not backend loss")
  settled_count = #sent
  basic_reply { id = assert(rejected), output = "late" }
  eq(#sent, settled_count, "rejected invocation releases capability waiter")
  eq(last_sent("tool.result", "accepted-invoke"), nil, "accepted invocation still awaits its reply")
  basic_reply { id = accepted, output = "read" }
  eq(last_sent("tool.result", "accepted-invoke").output, "read")
end

local function result_count(id)
  local total = 0
  for _, env in ipairs(sent) do
    if env.body.kind == action.result.kind and env.body.id == id then total = total + 1 end
  end
  return total
end
for _, stream_failure in ipairs({ false, true }) do
  local id = stream_failure and "rejected-stream-cancel" or "rejected-cancel"
  direct(action.request { id = id, operation = "shell.script", args = { script = "sleep 9", cwd = ".",
    timeout = { present = false, milliseconds = 0 } } })
  nefor.engine.deliver = function(_, payload)
    if json.decode(payload).operation == "capability.cancel" then
      return nil, { code = "invalid_framing", message = "bad cancel line" }
    end
    return deliver("basic-tools", payload)
  end
  local before_losses = #losses
  if stream_failure then
    nefor.engine.send = function(payload)
      if json.decode(payload).body.kind == action.stream.kind then error("invalid_framing") end
      return send(payload)
    end
    basic_reply { id = native_id(), stream = "stdout", text = "rejected" }
    eq(last_sent(action.result.kind, id).error_code, "output_rejected", "stream failure still settles actual id")
    eq(result_count(id), 1, "one physical stream-failure terminal")
  else
    direct(action.cancel { id = id })
    pump()
    eq(result_count(id), 0, "refused cancellation is not completion")
  end
  eq(#losses, before_losses, "a refused cancellation is not backend loss")
  local before_late = #sent
  basic_reply { id = native_id(), output = "late" }
  eq(#sent, before_late, "late result cannot duplicate settlement after cancel rejection")
  nefor.engine.deliver, nefor.engine.send = deliver, send
end

-- Even when stream, terminal (including fallback), and cancel all fail,
-- report the loss once and never let a late native reply recreate the waiter.
direct(action.request { id = "multiple-rejections", operation = "shell.script", args = {
  script = "sleep 9", cwd = ".", timeout = { present = false, milliseconds = 0 },
} })
local rejected_native_id = native_id()
local before_losses = #losses
nefor.engine.send = function(payload)
  local kind = json.decode(payload).body.kind
  if kind == action.stream.kind or kind == action.result.kind then error("invalid_framing") end
  return send(payload)
end
nefor.engine.deliver = function() return nil, { code = "invalid_framing", message = "bad cancel line" } end
basic_reply { id = rejected_native_id, stream = "stdout", text = "rejected" }
eq(#losses, before_losses + 1, "combined stream, terminal, and cancel failure signals loss once")
nefor.engine.deliver, nefor.engine.send = deliver, send
basic_reply { id = rejected_native_id, output = "late" }
eq(result_count("multiple-rejections"), 0, "late reply is inert even after combined rejection")

-- Native readiness is independent of tool advertisements, in either order.
do
  local barrier = require("libs.startup-readiness")._new {
    required_plugins = { "basic-tools", "git-worktree" }, required_tools = { "read_file" },
  }
  barrier.observe({ kind = "tool.register", tools = { { name = "read_file" } } }, false)
  barrier.observe({ kind = "git-worktree.hello" }, true)
  barrier.observe({ kind = "basic-tools.hello" }, false)
  assert(not barrier.snapshot().ready)
  barrier.observe({ kind = "git-worktree.hello" }, false)
  assert(barrier.snapshot().ready)
end

-- Keep admission capacity for detached executions distinct from reply slots.
-- Exercise real encoding and exact raw frames, not a decoded/re-encoded mock.
do
  local binding = require("libs.actions.private-replies").new("actions", "private-reader")
  local raw_frames, fail_send = {}, false
  local saved_send = nefor.engine.try_send
  nefor.engine.try_send = function(payload)
    if fail_send then return nil, "simulated append rejection" end
    raw_frames[#raw_frames + 1] = { origin = "step", payload = payload }
    return true
  end
  local function private_request(id, subscribed)
    return binding.request(action.request { id = id, executor = "actions", operation = "read_file",
      args = { path = id } }, subscribed)
  end
  fail_send = true
  eq(private_request("could-not-send", true), false)
  fail_send = false
  assert(private_request("could-not-send", true), "failed append releases registration")
  binding.detach("could-not-send")
  local queued = raw_frames[#raw_frames]
  local early = assert(binding.claim(queued, "could-not-send"))
  eq(binding.claim(queued, "could-not-send"), nil, "detached dispatch is one-shot")
  assert(binding.finish(early, action.result { id = "could-not-send", caller = "private-reader", output = "secret" }))
  eq(#raw_frames, 1, "detached result has no marker or public body")

  local pending = {}
  for i = 1, 128 do
    local id = "read-" .. i
    assert(private_request(id, true))
    pending[i] = assert(binding.claim(raw_frames[#raw_frames], id))
  end
  eq(private_request("reply-overflow", true), false)
  assert(private_request("no-waiter", false), "reply count cap must not reject an unsubscribed request")
  local detached = assert(binding.claim(raw_frames[#raw_frames], "no-waiter"))
  assert(binding.finish(detached, action.result { id = "no-waiter", caller = "private-reader", output = "secret" }))
  binding.detach("read-128")
  assert(private_request("late-subscription", true), "detach after claim releases reply capacity")
  assert(binding.finish(pending[128], action.result { id = "read-128", caller = "private-reader", output = "secret" }))
  local first = action.result { id = "read-1", caller = "private-reader", output = string.rep("a", 4 * 1024 * 1024 - 132 * 1024) }
  assert(binding.finish(pending[1], first))
  local marker = raw_frames[#raw_frames]
  local body = json.decode(marker.payload).body
  eq(body.kind, "action.result.pending")
  eq(body.output, nil)
  eq(binding.take({ payload = marker.payload, target = "basic-tools" }, body.token), nil)
  eq(binding.take({ payload = marker.payload .. " " }, body.token), nil)
  eq(binding.finish(pending[2], action.result { id = "read-2", caller = "private-reader", output = string.rep("b", 64 * 1024) }), false)
  assert(binding.finish(pending[2], action.result { id = "read-2", caller = "private-reader",
    error = "bounded terminal", error_code = "output_rejected" }), "reserve survives full success pool")
  local m2 = raw_frames[#raw_frames]
  eq(binding.take(m2, json.decode(m2.payload).body.token).error_code, "output_rejected")
  eq(binding.take(marker, body.token).output, first.output)
  eq(binding.take(marker, body.token), nil, "marker is one-shot")
  nefor.engine.try_send = saved_send
end


-- Run the exact stock private egress wrapper against deterministic ordered
-- tails. The real example agent test separately verifies native wire substitution.
do
  local module = require("libs.compositors.private-tool-replies")
  local function run(events, injection)
    local writes, attempts, frames = {}, {}, {}
    local seq = 0
    local stage = module.new { source = "basic-tools", now = function() return "stamp" end,
      encode = json.encode, check_frame = function() return true end,
      try_send = function(wire) frames[#frames + 1] = wire; return true end,
      mint = function() seq = seq + 1; return "token-" .. seq end }
    local source_retired = 0
    stage.bind_source(function() source_retired = source_retired + 1 end)
    local function marker(id)
      local slot = assert(stage.reserve(id, "read_file"))
      assert(stage.publish(slot, { kind = "tool.result", id = id, name = "read_file", output = id }))
      local wire = frames[#frames]
      local env = json.decode(wire)
      env.private_tool_marker_payload = wire
      return env
    end
    local envs = { prefix = { body = { kind = "prefix" } }, ordinary = { body = { kind = "ordinary" } },
      a = marker("a"), b = marker("b") }
    local wrapper = module.mag_egress { transport = stage,
      ordinary = function(entries)
        for _, env in ipairs(entries) do
          attempts[#attempts + 1] = env.body.kind
          if injection == "prefix" and env.body.kind == "prefix" then
            return nil, { code = "writer_closed", message = "closed pipe" }
          end
          writes[#writes + 1] = env.body.kind
        end
        return true
      end,
      deliver = function(peer, wire)
        eq(peer, "mag")
        local body = json.decode(wire).body
        attempts[#attempts + 1] = body.id
        if injection == "a" and body.id == "a" then
          return nil, { code = "unavailable", message = "no writer" }
        end
        writes[#writes + 1] = body.id
        return true
      end }
    local tail = {}
    for i, key in ipairs(events) do tail[i] = envs[key] end
    local ok, err = wrapper(tail)
    if injection then
      eq(ok, nil)
      eq(err.code, injection == "prefix" and "writer_closed" or "unavailable")
    end
    eq(source_retired, 0, "egress has not advanced the source fold")
    local wire_open = stage.wire_open()
    assert(stage.reserve("earlier-execute", "read_file"), "an earlier approved execution can still fold")
    stage.disconnect()
    wrapper { envs.b }
    stage.disconnect()
    eq(source_retired, 1, "ordered source retirement is idempotent")
    return ok, table.concat(writes, ","), table.concat(attempts, ","), wire_open
  end
  local ok, writes, attempts, live = run({ "prefix", "a" })
  assert(ok and live, "prefix reaches MAG before disconnection")
  eq(writes, "prefix,a"); eq(attempts, "prefix,a")
  ok, writes, attempts, live = run({ "prefix", "ordinary", "a", "b" }, "prefix")
  assert(not ok and not live, "closed writer awaits ordered broker loss")
  eq(writes, ""); eq(attempts, "prefix")
  ok, writes, attempts, live = run({ "prefix", "a", "b" }, "a")
  assert(not ok and not live, "unavailable writer stops egress")
  eq(writes, "prefix"); eq(attempts, "prefix,a")
end
-- The source detaches an already dispatched read on MAG loss without a
-- backend cancel, without a second loss, and without publishing late bytes.
do
  local module = require("libs.compositors.private-tool-replies")
  local frames, invokes = {}, {}
  local saved_send, saved_deliver = nefor.engine.try_send, nefor.engine.deliver
  nefor.engine.try_send = function(payload) frames[#frames + 1] = { origin = "step", payload = payload }; return true end
  nefor.engine.deliver = function(target, payload)
    eq(target, "basic-tools")
    invokes[#invokes + 1] = json.decode(payload)
    return true
  end
  local ordinal = 0
  local stage = module.new { source = "basic-tools", now = function() return "stamp" end,
    encode = json.encode, check_frame = function() return true end,
    try_send = function() error("late reply must not publish") end, mint = function() ordinal = ordinal + 1; return "private-slot-" .. ordinal end }
  local loss_count = 0
  local function loss() loss_count = loss_count + 1 end
  local private_actions = require("libs.actions.actor").new { name = "actions", on_loss = loss }
  local source = tools.basic_actor_spec { binary = "/bin/basic-tools", actions = private_actions,
    gate = "gate", max_read_bytes = 1024,
    prepared_writes = { cwd = "/fixture", decide = function() return "safe" end },
    private_file_result_transport = stage, on_capability_lost = loss }
  source.from_plugin_lines { '{"ready":true}' }
  source.receive_msg(raw("mag", { kind = "basic-tools.file.execute", sequence = 1, id = "private",
    from = "read-node", name = "read_file", subscribed = true, args = { path = "fixture" },
    invocation = { actor_id = "read-node", capability_id = "private" } }))
  private_actions.receive_msg(frames[#frames])
  eq(#invokes, 1, "exactly one native read before MAG loss")
  source.receive_msg(raw("gate", { kind = "basic-tools.tool.prepare", id = "write-assess",
    file_approval_id = "write-outer", name = "write_file", approval_policy = "Default",
    args = { path = "pending.txt", new_string = "must not execute" } }))
  eq(#invokes, 2, "private read and pending native write preparation")
  eq(invokes[2].operation, "write.prepare", "write was retained before loss")
  local frames_before = #frames
  local protocol = require("nefor.session_protocol")
  local function session(kind)
    source.receive_msg(raw("sessions", { kind = kind, session_id = "s", from_resume = true,
      producer_id = "new-opening", resume_id = "r" }))
  end
  session(protocol.session_start.kind)
  source.dependency_lost("mag")
  source.dependency_lost("mag")
  source.from_plugin_lines { json.encode { id = invokes[1].id, output = "late-result" } }
  source.from_plugin_lines { json.encode { id = "write-assess",
    output = { handle = "late", resolved = "/fixture/pending.txt" } } }
  eq(#invokes, 3, "only one discard, no read cancellation or write execution")
  eq(invokes[3].operation, "write.discard", "MAG loss retires pending write")
  eq(invokes[3].id, "write-assess", "discard addresses the pending write")
  eq(#frames, frames_before, "no post-loss result or marker")
  eq(loss_count, 0, "already known MAG loss does not manufacture another loss")
  nefor.engine.try_send, nefor.engine.deliver = saved_send, saved_deliver
end

-- A private read reply that cannot reach MAG detaches MAG and hands the
-- loss to the owner, which settles the runs waiting on it.
do
  local disconnected, reply_lost, capability_lost = 0, 0, 0
  local stage = { bind_source = function() end, reserve = function() return nil end,
    disconnect = function() disconnected = disconnected + 1 end }
  local source = tools.basic_actor_spec { binary = "/bin/basic-tools", gate = "gate", max_read_bytes = 1024,
    actions = require("libs.actions.actor").new { name = "actions", on_loss = error },
    prepared_writes = { cwd = "/fixture", decide = function() return "safe" end },
    private_file_result_transport = stage,
    on_capability_lost = function() capability_lost = capability_lost + 1 end,
    on_private_file_reply_lost = function() reply_lost = reply_lost + 1 end }
  source.from_plugin_lines { '{"ready":true}' }
  source.receive_msg(raw("mag", { kind = "basic-tools.file.execute", sequence = 1, id = "unreachable",
    from = "read-node", name = "read_file", subscribed = true, args = { path = "fixture" },
    invocation = { actor_id = "read-node", capability_id = "unreachable" } }))
  eq(disconnected, 1, "MAG's private replies are detached")
  eq(reply_lost, 1, "the owner settles MAG's waiting runs")
  eq(capability_lost, 0, "the owner, not the file source, decides what the loss means")
end

-- A pipe fault is not a caller exit. Native terminal output already accepted
-- at ingress wins; only unresolved backend work gets an unknown outcome.
do
  local lost = 0
  local router = require("libs.actions.actor").new { name = "actions", on_loss = function() lost = lost + 1 end }
  local backend = lines_backend(router, "basic-tools")
  local function request_action(id)
    router.receive_msg(raw("caller", action.request { executor = "actions", id = id, operation = "read_file",
      args = { path = id } }))
    return native_id()
  end
  local first = request_action("before-pipe-fault")
  local second = request_action("missing-after-pipe-fault")
  local pipe_fault = { kind = "transport_error", phase = "write", reason = { kind = "write_io" } }
  pipe_fault.peer = "caller"
  router.on_process_observation(pipe_fault)
  backend.result(first, { output = "accepted final output" })
  eq(last_sent("action.result", "before-pipe-fault").output, "accepted final output")
  pipe_fault.peer = "basic-tools"
  router.on_process_observation(pipe_fault)
  local missing = assert(last_sent("action.result", "missing-after-pipe-fault"))
  assert(missing.error:find("accepted outcomes are unknown", 1, true))
  local settled_after_fault = #sent
  backend.result(second, { output = "late" })
  router.on_process_observation { kind = "exit", peer = "basic-tools", outcome = { kind = "clean_exit" } }
  eq(#sent, settled_after_fault, "late native output and following OS exit cannot resettle either action")
  eq(lost, 1)
end

do
  local warn, warned = nefor.log.warn, 0
  nefor.log.warn = function(message, fields)
    eq(message, "tool-gate: delivery refused")
    eq(fields.error, "bad frame")
    warned = warned + 1
  end
  nefor.engine.deliver = function(peer, payload)
    if json.decode(payload).body.id == "refused" then return nil, { code = "invalid_framing", message = "bad frame" } end
    return deliver(peer, payload)
  end
  local gate = assert(tools.gate_spec("tool-gate", {}, { instruction_cwd = "/repo", instruction_actions = "actions" }))
  local function event(kind, id)
    return raw("basic-tools", { kind = kind, id = id })
  end
  local start = #delivered
  gate.receive_msg(event("tool-gate.tools.advertise", "refused"))
  gate.receive_msg(event("tool.prepared", "queued"))
  gate.receive_msg(event("basic-tools.file.execute", "private"))
  gate.receive_msg(event("tool.prepared", "later"))
  eq(warned, 1, "refused advertisement is logged")
  eq(#delivered, start + 2, "later gate rows forward once")
  for i, id in ipairs({ "queued", "later" }) do
    eq(delivered[start + i].target, "tool-gate")
    eq(delivered[start + i].envelope.from, "basic-tools", "the gate learns each message's sender")
    eq(delivered[start + i].envelope.body.id, id, "queue order is preserved")
  end
  nefor.engine.deliver, nefor.log.warn = deliver, warn
end

do
  local gate = assert(tools.gate_spec("tool-gate", {}, { instruction_cwd = "/repo" }))
  local function gate_request(id)
    gate.receive_msg(raw("mag", { kind = "tool-gate.tool.invoke", id = id, name = "read_file", args = { path = "x" } }))
  end
  nefor.engine.deliver = function(peer)
    eq(peer, "tool-gate")
    return nil, { code = "unavailable", message = "gate write refused" }
  end
  gate_request("gate-refused")
  nefor.engine.deliver = deliver
  assert(last_sent("tool.result", "gate-refused").error:find("gate write refused", 1, true))
  gate_request("gate-next")
  eq(delivered[#delivered].envelope.body.id, "gate-next", "gate continues after refusal")
  eq(last_sent("tool.result", "gate-next"), nil, "admission is not a result")
end

-- The gate reads a permission answer from the bus, and its lines become bus
-- messages under its name, after the hello its actor publishes for it.
do
  local gate = assert(tools.gate_spec("tool-gate", {}, { instruction_cwd = "/repo" }))
  local start = #delivered
  gate.receive_msg(raw("nefor-tui", { kind = "tool.permission_response", id = "outer-id-7", decision = "deny" }))
  gate.receive_msg(raw("tool-gate", { kind = "tool.permission_response", id = "own", decision = "approve" }))
  eq(#delivered, start + 1, "the gate does not read its own messages")
  same(delivered[start + 1], { target = "tool-gate", envelope = { from = "nefor-tui",
    body = { kind = "tool.permission_response", id = "outer-id-7", decision = "deny" } } })
  local published = #sent
  gate.from_plugin_lines({ '{"ready":true}', json.encode { kind = "tool-gate.mode_changed", mode = "safe" } })
  eq(sent[published + 1].from, "tool-gate")
  eq(sent[published + 1].body.kind, "tool-gate.hello", "the actor announces the ready gate")
  eq(sent[published + 2].from, "tool-gate")
  eq(sent[published + 2].body.kind, "tool-gate.mode_changed", "the gate's lines are published under its name")
end

-- The action waits for scope observation, whether it completes now or later.
do
  local deferred
  local hook_actor = require("libs.actions.actor").new {
    name = "actions", on_loss = error,
    before_dispatch = function(env, proceed)
      deferred = proceed
      if env.body.id == "immediate" then proceed() end
    end,
  }
  local backend = lines_backend(hook_actor, "basic-tools")
  for _, id in ipairs({ "immediate", "held" }) do
    local start = #delivered
    hook_actor.receive_msg(raw("mag", action.request { id = id, executor = "actions",
      operation = "read_file", args = { path = "scratch.txt" } }))
    eq(#delivered, start + (id == "immediate" and 1 or 0), "dispatch follows scope observation")
    deferred()
    eq(#delivered, start + 1, "action invokes exactly once even if the hook retained proceed")
    eq(delivered[#delivered].target, "basic-tools")
    backend.result(native_id(), { output = "fixture content" })
    eq(assert(last_sent("action.result", id)).output, "fixture content", "action still settles")
  end
end

-- Plugin lines fail one at a time: a line whose handling raises is skipped,
-- the rest of its batch is still handled, and its call is answered with an error.
do
  local error_log, logged = nefor.log.error, {}
  nefor.log.error = function(message, fields) logged[#logged + 1] = { message = message, fields = fields } end
  local settled = {}
  local stub_actions = { attach_peer = function()
    return {
      ready = function() return true end,
      result = function(id, body)
        if id == "middle" and body.output then error("fixture: result handler raised") end
        settled[#settled + 1] = { id = id, body = body }
      end,
    }
  end }
  local plugin = tools.git_worktree_actor_spec { binary = "/bin/git-worktree", actions = stub_actions }
  plugin.from_plugin_lines({
    json.encode { id = "first", output = { ok = true } },
    json.encode { id = "middle", output = { ok = true } },
    json.encode { id = "last", output = { ok = true } },
  })
  eq(#settled, 3, "every call in the batch settles")
  eq(settled[1].id, "first")
  eq(settled[1].body.output.ok, true, "earlier line handled")
  eq(settled[2].id, "middle")
  assert(settled[2].body.error:find("fixture: result handler raised", 1, true), "failed call answered with its error")
  eq(settled[3].id, "last")
  eq(settled[3].body.output.ok, true, "later line still handled")
  eq(#logged, 1, "the failed line is logged once")
  eq(logged[1].fields.id, "middle")

  -- Without an id there is no call to answer: the batch raises once it is
  -- handled, and the executor reports it.
  local seen = {}
  local bare = require("libs.json-lines-plugin").new {
    name = "bare", on_ready = function() end,
    on_line = function(value)
      if value.fail then error("fixture: bare line raised") end
      seen[#seen + 1] = value.n
    end,
  }
  local ok, err = pcall(bare.from_plugin_lines, { '{"n":1}', '{"fail":true}', '{"n":3}' })
  assert(not ok and tostring(err):find("fixture: bare line raised", 1, true))
  eq(table.concat(seen, ","), "1,3", "lines around an unanswerable failure are handled")
  eq(#logged, 2, "the line without an id is logged")
  nefor.log.error = error_log
end
return true
