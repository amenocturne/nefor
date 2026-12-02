-- basic-tools and git-worktree tool definitions and their capability wrapper.
-- Driven by engine/tests/capability_tools_test.rs.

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
  end,
}

local tools = require("libs.compositors.tools")

local function last_sent(kind, id)
  for index = #sent, 1, -1 do
    local body = sent[index].body
    if body.kind == kind and (id == nil or body.id == id) then return body, sent[index].from end
  end
end

local function hello(spec)
  spec.to_plugin({ { type = "event", from = "tool-gate", body = { kind = "tool-gate.hello" }, replay = false } })
  -- Round-trip through JSON exactly as the gate would receive it.
  return json.decode(json.encode(last_sent("tool-gate.tools.advertise")))
end

local function raw(from, body)
  return { origin = "step", payload = json.encode { type = "event", from = from, body = body } }
end

local function routed(spec, body, before_attachment)
  spec.receive_msg(raw("tool-gate", body), before_attachment)
end

local function invoke(spec, id, name, args)
  routed(spec, { kind = spec.name .. ".tool.invoke", id = id, name = name, args = args })
end

local function native_id()
  return delivered[#delivered].envelope.body.id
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
local worktree = tools.git_worktree_actor_spec {
  binary = "/bin/git-worktree", actions = actions,
}
eq(table.concat(worktree.command, " "), "/bin/git-worktree", "git-worktree has no gate flag")
local advertisements = #sent
hello(worktree)
eq(#sent, advertisements, "worktree backend does not advertise tools")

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
  for _, key in ipairs({ "receive_msg", "from_plugin" }) do
    local handler = spec[key]
    spec[key] = function(...)
      handler(...)
      pump()
    end
  end
  spec.from_plugin({ { body = { kind = spec.name .. ".hello" } } })
end

local function replay_control(kind, from_resume)
  return raw("sessions", { kind = "sessions." .. kind, from_resume = from_resume,
    session_id = "s", producer_id = "p", resume_id = "r" })
end

-- Replayed hello and replayed invocations are inert.
local before = #sent
basic.to_plugin({ { type = "event", from = "tool-gate", body = { kind = "tool-gate.hello" }, replay = true } })
basic.receive_msg(replay_control("session_start", true))
basic.receive_msg(replay_control("replay.start"))
invoke(basic, "replayed", "read_file", { path = "x" })
basic.receive_msg(replay_control("replay.end"))
routed(basic, { kind = "basic-tools.tool.invoke", id = "pre-attach", name = "read_file", args = { path = "x" } }, true)
eq(#sent, before, "replayed traffic emits nothing")
eq(#delivered, 0, "replayed traffic delivers nothing")

-- Invalid arguments are rejected in Lua before any capability request.
invoke(basic, "bad-1", "read_file", { path = "x", max_bytes = 20000 })
eq(last_sent("tool.result", "bad-1").error,
  "read_file: argument `max_bytes` must be at most 12345, got 20000", "configured cap enforced in Lua")
invoke(basic, "bad-2", "write_file", { path = "x", new_string = "y", mode = "append" })
eq(last_sent("tool.result", "bad-2").error,
  "write_file: unknown argument `mode`; accepted arguments: path, new_string, old_string",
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
eq(request.envelope.body.kind, "basic-tools.capability.invoke", "capability invoke kind")
assert(request.envelope.body.id ~= "gate-1", "native id is private")
eq(request.envelope.body.capability, "read_file", "capability name")
eq(#delivered, 1, "exactly one native execution for read_file")
eq(request.envelope.body.args.offset, 2, "validated arguments forwarded")
basic.from_plugin({ { type = "event", from = "basic-tools", body = {
  kind = "capability.result", id = native_id(), output = "text",
} } })
local result, from = last_sent("tool.result", "gate-1")
eq(result.output, "text", "capability output becomes tool output")
eq(from, "basic-tools", "result emitted as the source")

invoke(basic, "gate-2", "write_file", { path = "x", new_string = "" })
basic.from_plugin({ { type = "event", from = "basic-tools", body = {
  kind = "capability.result", id = native_id(), error = "io error",
} } })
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
  basic.from_plugin({ { body = { kind = "capability.result", id = id, output = "written" } } })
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
    rejected = json.decode(payload).body
    error("frame_too_large")
  end
  invoke(basic, "public-admission", "read_file", { path = "README.md" })
  nefor.engine.deliver = deliver
  eq(rejected.kind, "basic-tools.capability.invoke", "checked native admission attempted")
  assert(rejected.id ~= "public-admission")
  basic.from_plugin({ { body = { kind = "capability.result", id = rejected.id, output = "late" } } })
  local count = 0
  for i = start + 1, #sent do
    local body = sent[i].body
    if body.kind == "tool.result" then
      eq(body.id, "public-admission", "gate sees only the original public correlation")
      assert(body.error:find("publication failed", 1, true))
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

-- Activate the shell factory and relay its declared action to the same executor.
do
  local output = {}
  local shell = require("factories.process").script
  local instance = assert(shell.construct("shell-node", {
    script = "printf fixture", cwd = "/explicit",
    timeout = { present = false, milliseconds = 0 },
  }, function(body) output[#output + 1] = body end))
  eq(instance.deliver({}).status, "pending", "shell node starts a pending action")
  local action = output[#output]
  eq(action.kind, require("nefor.tool_protocol").capability_invoke.kind, "typed capability request")
  eq(action.class, "action", "shell node declares the direct action contract")
  local before = #delivered
  direct { kind = "action.request", id = "shell-action", operation = action.capability, args = action.request }
  eq(#delivered, before + 1, "exactly one native execution")
  local command = delivered[#delivered]
  eq(command.target, request.target, "shell and read_file share the native endpoint")
  eq(command.envelope.body.kind, request.envelope.body.kind, "same typed native request")
  eq(command.envelope.body.args.cwd, "/explicit", "the node's explicit cwd is preserved")
  eq(command.envelope.body.workflow_node, nil, "native executor does not know the caller kind")
  basic.from_plugin({ { type = "event", from = "basic-tools", body = {
    kind = "capability.result", id = native_id(),
    output = { stdout = "fixture", stderr = "", termination = { kind = "code", code = 0 } },
  } } })
  local terminal = assert(last_sent("action.result", "shell-action"))
  eq(instance.deliver({ kind = "reply", ref = action.ref, result = terminal.output }).status,
    "ok", "native result settles the shell node")
  eq(output[#output].value.stdout, "fixture", "typed shell result retained")
end

-- Scope duplicate suppression and cancellation to the originating caller.
do
  local function request(caller, id, operation, args)
    return raw(caller, action.request { executor = actions.name, id = id, operation = operation, args = args })
  end
  local function cancel(caller, id)
    actions.receive_msg(raw(caller, action.cancel { executor = actions.name, id = id }))
  end
  local before = #delivered
  local open = request("first", "shared", "git_worktree_open", { repository = "/r", path = "/p", branch = "" })
  actions.receive_msg(replay_control("session_start", true), true)
  actions.receive_msg(replay_control("replay.start"), true)
  actions.receive_msg(open)
  actions.receive_msg(replay_control("replay.end"))
  actions.receive_msg(open, true)
  eq(#delivered, before, "historical worktree requests are inert")
  actions.receive_msg(open)
  local first = native_id()
  actions.receive_msg(open)
  eq(#delivered, before + 1, "same caller cannot replace an outstanding request")
  actions.receive_msg(request("second", "shared", "git_worktree_open", { repository = "", path = "", branch = "b" }))
  local second = native_id()
  assert(first ~= second)
  eq(#delivered, before + 2, "independent caller using same id is dispatched")
  eq(delivered[#delivered].target, "git-worktree", "worktree backend remains distinct")
  basic.from_plugin({ { body = { kind = "capability.result", id = first, output = "wrong peer" } } })
  eq(last_sent(action.result.kind, "shared"), nil, "unrelated backend cannot settle the action")
  cancel("unrelated", "shared")
  worktree.from_plugin({ { body = { kind = "capability.result", id = first,
    output = { ok = false, error = { kind = "invalid_branch" } },
  } } })
  eq(last_sent(action.result.kind, "shared").caller, "first", "result identifies the caller")
  eq(last_sent(action.result.kind, "shared").output.error.kind, "invalid_branch", "typed Git error is preserved")
  cancel("second", "shared")
  actions.receive_msg(open)
  local reused = native_id()
  assert(reused ~= first and reused ~= second)
  local count = #sent
  for _, late in ipairs({ first, second }) do
    worktree.from_plugin({ { body = { kind = "capability.result", id = late, output = "late" } } })
  end
  eq(#sent, count, "late replies cannot settle a reused id")
  worktree.from_plugin({ { body = { kind = "capability.result", id = reused, output = "new" } } })
  eq(last_sent(action.result.kind, "shared").output, "new", "reuse after settlement works")

  local timeout = { present = true, milliseconds = 100 }
  for _, process in ipairs({
    { "shell.script", { cwd = "/p", script = "cat", timeout = timeout, stdin = "shell input" } },
    { "process.exec", { cwd = "/p", argv = { "cat" }, timeout = timeout, stdin = "argv input" } },
  }) do
    local before = #delivered
    actions.receive_msg(request("first", "process", process[1], process[2]))
    eq(#delivered, before + 1, "direct invocation uses the process backend")
    eq(delivered[#delivered].envelope.body.args.stdin, process[2].stdin, "optional stdin survives validation")
    local id = native_id()
    cancel("second", "process")
    eq(#delivered, before + 1, "wrong caller cannot cancel")
    cancel("first", "process")
    cancel("first", "process")
    eq(#delivered, before + 2, "duplicate cancel sends one native cancel")
    eq(native_id(), id, "process cancel uses the native correlation")
    basic.from_plugin({ { body = { kind = "capability.result", id = id, error = "cancelled" } } })
    eq(last_sent(action.result.kind, "process"), nil, "late process result cannot settle detached waiter")
  end

  for _, operation in ipairs({
    { basic, "write_file", { path = "fixture", new_string = "value" } },
    { worktree, "git_worktree_open", { repository = "/r", path = "/p", branch = "b" } },
  }) do
    local spec = operation[1]
    local before = #delivered
    direct(action.request { id = "detach", operation = operation[2], args = operation[3] })
    local id = native_id()
    direct(action.cancel { id = "detach" })
    eq(#delivered, before + 1, "file/Git detachment never sends a native cancel")
    local count = #sent
    spec.from_plugin({ { body = { kind = "capability.result", id = id, output = "late" } } })
    eq(#sent, count, "file/Git cancellation drops correlation at the actor")
    eq(last_sent(action.result.kind, "detach"), nil, "no action settlement for a detached result")
  end

  before = #delivered
  for index, invalid in ipairs({
    { "git_worktree_open", { repository = "/r", branch = "b" } },
    { "shell.script", { cwd = "/p", script = "true", timeout = { present = false, milliseconds = 1 } } },
    { "process.exec", { cwd = "/p", argv = { "ls", false }, timeout = { present = false, milliseconds = 0 } } },
    { "read_file", { path = "x", offset = -1 } },
    { "read_image", { path = "x", root = "/implicit" } },
    { "write_file", { path = "x" } },
  }) do
    local id = "bad-action-" .. index
    actions.receive_msg(request("first", id, invalid[1], invalid[2]))
    assert(last_sent(action.result.kind, id).error)
  end
  eq(#delivered, before, "malformed actions never dispatch")

  local image = { media_type = "image/png", filename = "fixture.png", data = "YQ==" }
  invoke(basic, "image", "read_image", { path = "fixture.png" })
  basic.from_plugin({ { body = { kind = "capability.result", id = native_id(), output = image } } })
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
basic.from_plugin({ { type = "event", from = "basic-tools", body = {
  kind = "capability.stream", id = native_id(), stream = "stdout", text = "partial", skipped_bytes = 17,
} } })
local process_id = native_id()
local stream = last_sent(action.stream.kind, "process-stream")
eq(stream.text, "partial", "capability stream becomes action.stream")
eq(stream.stream, "stdout", "stream channel preserved")
eq(stream.skipped_bytes, 17, "preview byte loss survives the capability wrapper")
direct(action.cancel { id = "process-stream" })
local cancel = delivered[#delivered].envelope.body
eq(cancel.kind, "basic-tools.capability.cancel", "cancel delivered to the binary")
eq(cancel.id, process_id, "cancel names the native invocation")
local count = #sent
basic.from_plugin({ { type = "event", from = "basic-tools", body = {
  kind = "capability.result", id = native_id(), error = "cancelled",
} } })
eq(#sent, count, "a cancelled invocation's late result is dropped")

-- git-worktree structured output passes through unchanged.
direct(action.request { id = "git-open", operation = "git_worktree_open",
  args = { repository = "/r", path = "/p", branch = "b" } })
eq(delivered[#delivered].envelope.body.kind, "git-worktree.capability.invoke", "worktree capability kind")
worktree.from_plugin({ { type = "event", from = "git-worktree", body = {
  kind = "capability.result", id = native_id(), output = { ok = false, error = { kind = "git-failed" } },
} } })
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
  local timeout = { present = false, milliseconds = 0 }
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
  eq(delivered[#delivered].envelope.body.capability, "read_file", "the invoke reaches the capability")
  basic.from_plugin({ { type = "event", from = "basic-tools", body = {
    kind = "capability.result", id = native_id(), output = "text",
  } } })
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

-- Other binary events are republished verbatim.
basic.from_plugin({ { type = "event", from = "basic-tools", body = { kind = "basic-tools.hello", version = "v" } } })
eq(last_sent("basic-tools.hello").version, "v", "hello republished")

local send = nefor.engine.send
nefor.engine.send = function(payload)
  if json.decode(payload).body.kind == "tool.prepared" then error("frame_too_large") end
  return send(payload)
end
local before_prepare = #delivered
routed(basic, { kind = "basic-tools.tool.prepare", id = "rejected-prepare", name = "read_file",
  args = { path = "x" }, approval_policy = "ReadOnly" })
eq(last_sent("tool.prepared", "rejected-prepare"), nil, "rejected prepare did not publish")
eq(last_sent("tool.result", "rejected-prepare").error_code, "output_rejected", "prepare has a checked terminal fallback")
eq(#delivered, before_prepare, "no native execution on rejected prepare")
nefor.engine.send = send

nefor.engine.send = function(payload)
  local body = json.decode(payload).body
  if body.kind == action.stream.kind then error("frame_too_large") end
  return send(payload)
end
direct(action.request { id = "rejected-stream", operation = "shell.script", args = { script = "sleep 9", cwd = ".",
  timeout = { present = false, milliseconds = 0 } } })
basic.from_plugin({ { type = "event", body = {
  kind = "capability.stream", id = native_id(), stream = "stdout", text = "rejected",
} } })
eq(delivered[#delivered].envelope.body.kind, "basic-tools.capability.cancel", "rejection cancels owned process")
eq(last_sent(action.result.kind, "rejected-stream").error_code, "output_rejected", "bounded owner failure")
local cancels = #delivered
direct(action.cancel { id = "rejected-stream" })
eq(#delivered, cancels, "stream failure releases invocation ownership")
local settled_count = #sent
basic.from_plugin({ { type = "event", body = { kind = "capability.result", id = native_id(), output = "late" } } })
eq(#sent, settled_count, "no duplicate terminal")
nefor.engine.send = send

local deliver = nefor.engine.deliver
nefor.engine.deliver = function() error("typed_admission", 0) end
nefor.engine.error_kind = function(fault) return fault == "typed_admission" and "frame_too_large" or nil end
invoke(basic, "rejected-invoke", "read_file", { path = "x" })
assert(last_sent("tool.result", "rejected-invoke").error:find("prior effects are unknown", 1, true))
settled_count = #sent
basic.from_plugin({ { type = "event", body = { kind = "capability.result", id = "rejected-invoke", output = "late" } } })
eq(#sent, settled_count, "rejected invocation releases capability waiter")
nefor.engine.deliver = deliver

-- Cancellation rejection is authority loss, even when source.cancel catches
-- handler errors. Stream rejection must still settle its actual invocation.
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
    if json.decode(payload).body.kind == "basic-tools.capability.cancel" then
      error("typed_admission", 0)
    end
    return deliver("basic-tools", payload)
  end
  local before_losses = #losses
  if stream_failure then
    nefor.engine.send = function(payload)
      if json.decode(payload).body.kind == action.stream.kind then error("frame_too_large") end
      return send(payload)
    end
    basic.from_plugin({ { body = {
      kind = "capability.stream", id = native_id(), stream = "stdout", text = "rejected",
    } } })
    eq(last_sent(action.result.kind, id).error_code, "output_rejected", "stream failure still settles actual id")
    eq(result_count(id), 1, "one physical stream-failure terminal")
  else
    direct(action.cancel { id = id })
    pump()
    eq(result_count(id), 0, "cancel authority loss is not fabricated completion")
  end
  eq(#losses, before_losses + 1, "cancel rejection reconciles once through surviving authority")
  eq(losses[#losses].peer, "basic-tools", "lost capability identity")
  assert(losses[#losses].message:find("outcomes are unknown", 1, true))
  local before_late = #sent
  basic.from_plugin({ { body = { kind = "capability.result", id = native_id(), output = "late" } } })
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
  if kind == action.stream.kind or kind == action.result.kind then error("frame_too_large") end
  return send(payload)
end
nefor.engine.deliver = function() error("typed_admission", 0) end
basic.from_plugin({ { body = { kind = "capability.stream", id = rejected_native_id,
  stream = "stdout", text = "rejected" } } })
eq(#losses, before_losses + 1, "combined stream, terminal, and cancel failure signals loss once")
nefor.engine.deliver, nefor.engine.send = deliver, send
basic.from_plugin({ { body = { kind = "capability.result", id = rejected_native_id, output = "late" } } })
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

return true
