-- The shipped tool boundary retains repository discovery and ordinary skills.
-- Driven by executor/tests/read_only_tools_test.rs with isolated on-disk fixtures.

local function assert_true(cond, msg)
  if not cond then error("assertion failed: " .. (msg or "(no message)"), 2) end
end

local captured
local replies = {}
nefor.engine = {
  now = function() return 0 end,
  send = function(payload)
    local decoded = nefor.json.decode(payload)
    local body = decoded.body or {}
    if body.kind == "tool-gate.tools.advertise" then captured = body.tools end
    if body.kind == "tool.result" then replies[body.id] = body end
  end,
}

local rot = require("libs.read-only-tools")
local removed = { "list_dir", "search_text", "python-read", "instructions" }
local invocation = 0

local function advertise(spec)
  captured = nil
  spec.receive_msg({ origin = "plugin", payload = nefor.json.encode({
    body = { kind = "tool-gate.hello" },
  }) })
  local names = {}
  for _, tool in ipairs(captured or {}) do names[tool.name] = true end
  return names
end

local function invoke(spec, name, args)
  invocation = invocation + 1
  local id = "tool-call-" .. invocation
  spec.receive_msg({ origin = "plugin", payload = nefor.json.encode({ body = {
    kind = "read-only-tools.tool.invoke", id = id, name = name, args = args,
  } }) })
  return assert(replies[id], "every invocation settles its tool result")
end

local spec, err = rot.build { gate = "tool-gate", include = { "discover_instruction_files" } }
assert_true(spec == nil and err.code == "invalid_setting" and err.message:find("instruction_cwd", 1, true),
  "missing discovery base is rejected at build time")

local remaining = rot.build { gate = "tool-gate", instruction_cwd = READ_ONLY_TEST_WORKSPACE, skills_dir = (NEFOR_CONFIG_DIR or ".") .. "/skills", include = { "discover_instruction_files", "skill" } }
local names = advertise(remaining)
assert_true(names.discover_instruction_files and names.skill, "remaining tools are advertised")
for _, name in ipairs(removed) do
  assert_true(not names[name], "removed tool is not advertised: " .. name)
  assert_true(not pcall(rot.build, { gate = "tool-gate", skills_dir = (NEFOR_CONFIG_DIR or ".") .. "/skills", include = { name } }), "removed base tool cannot be registered: " .. name)
  local reply = invoke(remaining, name, {})
  assert_true(type(reply.error) == "string" and reply.output == nil, "removed invocation fails: " .. name)
end

local skill = invoke(remaining, "skill", { name = "example" })
assert_true(skill.output == "Ordinary workflow skill.\n" and skill.error == nil,
  "ordinary skill loading retains its complete configured content")
local discovery = invoke(remaining, "discover_instruction_files", {
  scope = "subfolders",
})
assert_true(discovery.error == nil and discovery.output:find("AGENTS.md", 1, true)
  and discovery.output:find("nested/CLAUDE.md", 1, true), "repository instruction discovery remains callable")
assert_true(not discovery.output:find("Root repository guidance", 1, true),
  "discovery lists instruction paths without loading their contents")

-- The actual example agent source advertises a surviving capability and can satisfy
-- a readiness barrier without any deleted base tool.
local example = rot.build { gate = "tool-gate", instruction_cwd = READ_ONLY_TEST_WORKSPACE,
  instruction_actions = "actions", include = { "discover_instruction_files" },
  extra_tools = require("tools")({ skills_folders = {} }, 32 * 1024) }
local example_names = advertise(example)
assert_true(example_names.discover_instruction_files, "example agent advertises repository discovery")
for _, name in ipairs(removed) do
  assert_true(not example_names[name], "example agent does not advertise removed tool: " .. name)
end
local ready = false
local barrier = require("libs.startup-readiness")._new {
  required_plugins = {}, required_tools = { "discover_instruction_files" },
  on_ready = function() ready = true end,
}
barrier.observe({ kind = "tool.register", tools = captured })
assert_true(ready, "surviving example agent advertisement satisfies readiness")
assert_true(invoke(example, "discover_instruction_files", {
  path = "nested", scope = "subfolders",
}).error == nil, "example agent dispatches the surviving capability")

assert_true(next(advertise(rot.build { gate = "tool-gate", skills_dir = (NEFOR_CONFIG_DIR or ".") .. "/skills" })) == nil, "base tools remain opt-in")
assert_true(not pcall(rot.build, { gate = "tool-gate", skills_dir = (NEFOR_CONFIG_DIR or ".") .. "/skills", include = { "does_not_exist" } }), "unknown base name fails")
assert_true(not pcall(rot.build, { gate = "tool-gate", skills_dir = (NEFOR_CONFIG_DIR or ".") .. "/skills", include = { "skill", "skill" } }), "duplicate base name fails")

local tool = require("libs.tool")
local function custom_display(label)
  return {
    compact = { label = label }, expanded = { label = label, fields = {} },
    result = { kind = "content", fields = {} },
  }
end
local custom = tool.define {
    permission = "ReadOnly",
    approval = { ReadOnly = { decide = "safe", describe = tool.nothing }, Default = { decide = "safe", describe = tool.nothing } }, prepare = tool.nothing,
  name = "custom", description = "Custom lookup",
  parameters = { type = "object", properties = { value = { type = "string" } }, required = { "value" } },
  display = custom_display("Custom"),
  execute = function(args, call) call.ok(args.value) end,
}
local extras = rot.build { gate = "tool-gate", skills_dir = (NEFOR_CONFIG_DIR or ".") .. "/skills", include = { "skill" }, extra_tools = { custom } }
local extra_names = advertise(extras)
assert_true(extra_names.skill and extra_names.custom, "config extras compose with remaining base tools")
assert_true(invoke(extras, "custom", { value = "custom result" }).output == "custom result",
  "custom handler still receives its arguments and settles the invocation")
local undeclared = invoke(extras, "custom", { value = "x", path = "alias" })
assert_true(undeclared.error == "custom: unknown argument `path`; accepted arguments: value",
  "extra tool schemas are closed: " .. tostring(undeclared.error))
assert_true(invoke(extras, "skill", { name = 3 }).error
  == "skill: argument `name` must be exactly one of: string or array of string, got integer",
  "base tool arguments are validated before the handler")
assert_true(invoke(extras, "skill", { name = {} }).error == "skill: name must list at least one skill",
  "an empty skill list is a semantic error")
assert_true(not pcall(rot.build, { gate = "tool-gate", skills_dir = (NEFOR_CONFIG_DIR or ".") .. "/skills",
  include = { "skill" }, extra_tools = { tool.define {
    permission = "ReadOnly",
    approval = { ReadOnly = { decide = "safe", describe = tool.nothing }, Default = { decide = "safe", describe = tool.nothing } }, prepare = tool.nothing,
    name = "skill", description = "x", parameters = { type = "object" },
    display = custom_display("skill"), execute = function(_, call) call.ok("unexpected") end,
  } },
}), "extra tool cannot collide with an included base name")

-- A checked output rejection is settled by the invocation owner using a small
-- correlated error. A failing extra must not send a second result after success.
do
  local send = nefor.engine.send
  local rejected, terminals = 0, 0
  nefor.engine.send = function(payload)
    local body = nefor.json.decode(payload).body
    if body.kind == "tool.result" and type(body.output) == "string" and #body.output > 1024 then
      rejected = rejected + 1
      error("invalid_framing")
    end
    if body.kind == "tool.result" then terminals = terminals + 1 end
    return send(payload)
  end
  local result = invoke(extras, "custom", { value = string.rep("Ж", 2048) })
  assert_true(result.output == nil and result.error_code == "output_rejected",
    "rejected response becomes one correlated terminal")
  assert_true(rejected == 1 and terminals == 1, "no recursive fallback")
  local later = invoke(extras, "custom", { value = "later response" })
  assert_true(later.output == "later response", "producer remains usable after rejection")
  nefor.engine.send = send
end
for _, already_settled in ipairs({ false, true }) do
  local terminals = 0
  local send = nefor.engine.send
  nefor.engine.send = function(payload)
    if nefor.json.decode(payload).body.kind == "tool.result" then terminals = terminals + 1 end
    return send(payload)
  end
  local failing = rot.build { gate = "tool-gate", skills_dir = (NEFOR_CONFIG_DIR or ".") .. "/skills", extra_tools = { tool.define {
    permission = "ReadOnly",
    approval = { ReadOnly = { decide = "safe", describe = tool.nothing }, Default = { decide = "safe", describe = tool.nothing } }, prepare = tool.nothing,
    name = "custom", description = "Failing custom tool",
    parameters = { type = "object" }, display = custom_display("custom"),
    execute = function(_, emit)
      if already_settled then emit.ok("completed") end
      emit.err("expected external invocation failure")
    end,
  } } }
  local result = invoke(failing, "custom", {})
  assert_true(terminals == 1, "failed invocation settles exactly once")
  assert_true(already_settled and result.output == "completed" or not already_settled and result.error == "expected external invocation failure")
  nefor.engine.send = send
end

-- Count physical publications, not dictionary entries: retained callbacks
-- cannot settle twice or publish a terminal after cancellation.
do
  local terminals, retained = 0, nil
  local send = nefor.engine.send
  nefor.engine.send = function(payload)
    if nefor.json.decode(payload).body.kind == "tool.result" then terminals = terminals + 1 end
    return send(payload)
  end
  local guarded = rot.build { gate = "tool-gate", skills_dir = (NEFOR_CONFIG_DIR or ".") .. "/skills", extra_tools = { tool.define {
    permission = "ReadOnly",
    approval = { ReadOnly = { decide = "safe", describe = tool.nothing }, Default = { decide = "safe", describe = tool.nothing } }, prepare = tool.nothing,
    name = "custom", description = "Callback settlement guard",
    parameters = { type = "object" }, display = custom_display("custom"),
    execute = function(_, call)
      retained = call
      call.ok("first")
      call.err("second")
      call.ok("third")
    end,
  } } }
  assert_true(invoke(guarded, "custom", {}).output == "first", "first callback owns the result")
  assert_true(terminals == 1 and retained.settled(), "callbacks publish once")
  local delayed = rot.build { gate = "tool-gate", skills_dir = (NEFOR_CONFIG_DIR or ".") .. "/skills", extra_tools = { tool.define {
    permission = "ReadOnly",
    approval = { ReadOnly = { decide = "safe", describe = tool.nothing }, Default = { decide = "safe", describe = tool.nothing } }, prepare = tool.nothing,
    name = "custom", description = "Deferred callback",
    parameters = { type = "object" }, display = custom_display("custom"),
    execute = function(_, call) retained = call end,
  } } }
  delayed.receive_msg({ payload = nefor.json.encode({ body = {
    kind = "read-only-tools.tool.invoke", id = "late-callback", name = "custom", args = {},
  } }) })
  assert_true(not retained.settled(), "deferred invocation is pending")
  delayed.receive_msg({ payload = nefor.json.encode({ body = {
    kind = "read-only-tools.tool.cancel", id = "late-callback",
  } }) })
  retained.ok("late success")
  retained.err("late failure")
  assert_true(retained.settled() and terminals == 1, "cancelled callbacks publish nothing")
  nefor.engine.send = send
end

local display = require("nefor.tool_display")
local contract = {
  compact = { label = "Read file", primary = { label = "path", select = { source = "args", path = "path" }, kind = "path" } },
  expanded = { label = "Read file", fields = {} },
  result = { kind = "receipt", text = "content loaded", fields = {} },
}
local projection = assert(display.project(contract, { path = "README.md" }, "payload bytes", false))
assert_true(projection.label == "Read file" and projection.primary == "README.md", "display projects semantic label and primary")

-- Drive the actual stock tool, Actions correlation, and the managed Git peer
-- adapter. Only the native process's receipt is supplied by the fixture.
do
  local send = nefor.engine.send
  local request, result, native, refuse_delivery
  local actions = require("libs.actions.actor").new { name = "actions", on_loss = function() end }
  local tools = require("libs.compositors.tools")
  local git = assert(tools.git_worktree_actor_spec { binary = "git-worktree", actions = actions })
  git.child = { write = function(_, line) return nefor.engine.record_write(git.name, line) end }
  local function event(from, body)
    return { origin = "step", payload = nefor.json.encode({ type = "event", from = from, body = body }) }
  end
  nefor.engine.send = function(payload)
    local env = nefor.json.decode(payload)
    if env.body.kind == "action.request" then request = { origin = "step", payload = payload } end
    if env.body.kind == "action.result" then result = { origin = "step", payload = payload } end
    send(payload)
  end
  nefor.engine.record_write = function(peer, payload)
    assert(peer == "git-worktree")
    if refuse_delivery then return nil, { code = "invalid_framing", message = "invalid git-worktree request line" } end
    native = nefor.json.decode(payload)
    return true
  end
  local popen = io.popen
  io.popen = function() error("managed discovery must not shell out") end
  local function start(id, path)
    request, result, native = nil, nil, nil
    example.receive_msg(event("tool-gate", {
      kind = "read-only-tools.tool.invoke", name = "discover_instruction_files", id = id, args = { path = path },
    }))
    assert(not replies[id], "auto discovery returns control before settlement")
    actions.receive_msg(assert(request), false)
  end
  local function reply(id, output)
    git.on_stdout(nefor.json.encode({ id = id, output = output }))
  end
  local function finish(output)
    reply(assert(native).id, output)
    example.receive_msg(assert(result), false)
  end
  local root = READ_ONLY_TEST_WORKSPACE
  start("not-ready", "nested")
  example.receive_msg(assert(result), false)
  assert(replies["not-ready"].error_code == "peer_unavailable" and not native)
  git.on_stdout('{"ready":true}')
  start("managed-root", "nested/CLAUDE.md")
  assert(native.operation == "git_worktree_root" and native.args.directory == root .. "/nested")
  reply("other", { ok = true, root = root })
  assert(not result, "an unrelated native receipt cannot settle discovery")
  finish({ ok = true, root = root })
  local output = assert(replies["managed-root"].output)
  assert(output:find("AGENTS.md", 1, true) < output:find("nested/CLAUDE.md", 1, true))
  start("managed-no-root", "nested")
  finish({ ok = false, error = { operation = "root", kind = "no-worktree",
    message = "Not inside a Git worktree" } })
  local fallback = assert(replies["managed-no-root"].output)
  assert(fallback:find("Instruction files for " .. root .. "/nested\n", 1, true)
    and fallback:find("- CLAUDE.md", 1, true) and not fallback:find("AGENTS.md", 1, true))
  start("path-failure", "missing/nested")
  finish({ ok = false, error = { operation = "root", kind = "git-failed", message = "Cannot change directory" } })
  assert(replies["path-failure"].error_code == "git_query" and not replies["path-failure"].output)
  refuse_delivery = true
  start("transport-failure", "nested")
  refuse_delivery = false
  example.receive_msg(assert(result), false)
  assert(replies["transport-failure"].error_code == "transport" and not replies["transport-failure"].output)
  local project_notice = require("skills").deferred_project_notice
  local notice, prepare = project_notice({ "skills" }, root)
  local gate = assert(tools.gate_spec("tool-gate", { "tool-gate" }, {
    instruction_cwd = root, instruction_actions = actions.name,
  }))
  gate.child = { write = function(_, line) return nefor.engine.record_write(gate.name, line) end }
  local started, forwarded = false, {}
  nefor.engine.cwd = function() return root end
  local deliver = nefor.engine.record_write
  nefor.engine.record_write = function(peer, payload)
    if peer ~= gate.name then return deliver(peer, payload) end
    forwarded[#forwarded + 1] = nefor.json.decode(payload).body.kind
    return true
  end
  prepare(gate.resolve_instruction_scope, function(ok, prepare_err) started = assert(ok, prepare_err and prepare_err.message) end)
  assert(not started and not pcall(notice, root))
  actions.receive_msg(request, false)
  assert(native.operation == "git_worktree_root")
  reply(native.id, { ok = true, root = root })
  gate.receive_msg(result, false)
  assert(started and notice(root) == nil)

  local seen_notice = false
  local capture = nefor.engine.send
  local notice_kind = require("nefor.chat_protocol").instruction_notice.kind
  nefor.engine.send = function(payload)
    local body = nefor.json.decode(payload).body
    if body.kind == notice_kind then
      assert(#forwarded == 1, "the reminder must precede invocation delivery")
      seen_notice = true
    end
    capture(payload)
  end
  local gate_translator = require("tool-gate").translator(gate.name)
  local run_started = require("nefor.graph_protocol").run_started.kind
  local capability_id = "test-scope/read"
  for _, row in ipairs({
    { from = "reader", body = { kind = gate_translator.kinds.tool_advertise, tools = {
      { name = "read_file", context = { folders = { { from = "file_path" } } },
        display = require("nefor.tool_display").generic("read_file") },
    } } },
    { from = "mag", body = { kind = run_started, session_id = "test-session", run_id = "test-run",
      scope = "test-scope", principal = "lead" } },
    { from = "mag", body = { kind = gate_translator.kinds.outbound_tool_invoke, name = "read_file",
      from = "test-actor", id = capability_id, args = { path = root .. "/nested/ordinary.txt" },
      invocation = { session_id = "test-session", run_id = "test-run", run_scope = "test-scope",
        actor_id = "test-actor", capability_id = capability_id, principal = "lead" } } },
    { from = "reader", body = { kind = "tool-gate.set_mode", mode = "safe" } },
  }) do
    gate.receive_msg({ origin = "step", payload = nefor.json.encode {
      type = "event", from = row.from, ts = 0, body = row.body } }, false)
  end
  assert(#forwarded == 1 and not seen_notice)
  actions.receive_msg(request, false)
  assert(native.args.directory == root .. "/nested")
  reply(native.id, { ok = true, root = root })
  gate.receive_msg(result, false)
  assert(seen_notice and forwarded[2] == gate_translator.kinds.outbound_tool_invoke and forwarded[3] == "tool-gate.set_mode")
  nefor.engine.send, nefor.engine.record_write = capture, deliver

  start("lost-peer", "nested")
  actions.process_lost("git-worktree")
  example.receive_msg(assert(result), false)
  assert(replies["lost-peer"].error_code == "peer_unavailable" and not replies["lost-peer"].output)
  request = nil
  assert(invoke(example, "discover_instruction_files", { path = "nested", scope = "subfolders" }).output)
  assert(not request, "subfolder discovery must not request Git even when the peer is lost")
  io.popen = popen
  nefor.engine.send, nefor.engine.record_write = send, nil
end
