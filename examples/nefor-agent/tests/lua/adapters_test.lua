-- nefor-agent/adapters_test.lua — unit tests for the gate invocation check
-- and the example's MAG actor.
--
-- Loaded by `executor/tests/example_adapters_test.rs`, which installs a mock
-- `nefor.engine` that records every `send` and `deliver` call (both into
-- `_test.calls()`) and accumulates a synthetic bus log on each `send`
-- (`_test.bus_log()`).

local json = nefor.json

local function reset()
  _test.calls_clear()
  _test.bus_log_clear()
end

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format(
      "assertion failed: %s\n  expected: %s\n  actual:   %s",
      msg or "values differ",
      tostring(expected),
      tostring(actual)
    ))
  end
end

local function test_gate_invocation_is_bound_to_call_and_session()
  local invocations = require("libs.invocation")
  local body = {
    id = "gate-1", caller_id = "scope/cap-1", from = "worker", approval_policy = "Default",
    invocation = {
      session_id = "session", run_id = "parent", run_scope = "scope", actor_id = "worker",
      capability_id = "scope/cap-1", principal = "subagent", creator_policy = "ReadOnly",
    },
  }
  local accepted = assert(invocations.validate_gate_call(body, "session"))
  assert_eq(accepted.creator_policy, "ReadOnly")
  assert_eq(accepted.run_id, "parent")
  assert_eq(invocations.validate_gate_call(body, "stale"), nil)
  body.caller_id = "scope/cap-2"
  assert_eq(invocations.validate_gate_call(body, "session"), nil)
end

-- The MAG actor speaks JSON lines to its process: `{ from, body }` in, bare
-- bodies out. It reads the bus itself.
local function mag_owner()
  reset()
  local mag = require("nodes.mag_process")({
    program = "mag-plugin", nodes = "declarations.json",
  }, require("libs.private-bodies").new())
  mag.child = { write = function(_, line) return nefor.engine.record_write(mag.name, line) end }
  return mag
end

local function lines_to_mag()
  local lines = {}
  for _, call in ipairs(_test.calls()) do
    if call.target == "mag" then lines[#lines + 1] = json.decode(call.payload) end
  end
  return lines
end

local function test_mag_live_inputs()
  local spec = mag_owner()
  local function row(body)
    return { origin = "step",
      payload = json.encode { from = "worker", type = "event", body = body } }
  end
  local done = { kind = "graph.node.done", node_id = "node", firing_id = "fire", run_id = "run",
    outputs = { { wire = "example", value = 42 } } }
  spec.receive_msg(row { kind = "mag.deferred_reply" })
  spec.on_stdout('{"ready":true}')
  for _, entry in ipairs({ row { kind = "graph.node.cancel" }, row(done), row { kind = "mag.interrupt_run" },
      row { kind = "mag.kill_run" } }) do
    spec.receive_msg(entry)
  end
  local kinds = {}
  for _, line in ipairs(lines_to_mag()) do
    assert_eq(line.from, "worker")
    kinds[#kinds + 1] = line.body.kind
    if line.body.kind == done.kind then assert_eq(line.body.outputs[1].value, 42) end
  end
  assert_eq(table.concat(kinds, ","), "mag.deferred_reply,graph.node.done,mag.interrupt_run,mag.kill_run")
end

local function test_mag_addressed_inputs()
  local spec = mag_owner()
  local function step(kind, target, from)
    local event = { type = "event", from = from or "mag-worker", body = { kind = kind } }
    return { origin = "step", target = target, payload = json.encode(event) }
  end
  for _, entry in ipairs({ step("mag.load", "other"), step("mag.inspect", "mag"), step("mag.build", "mag"), step("mag.execute", "mag"),
      step("mag.kill_run", "other"), step("graph.node.done"), step("mag.deferred_reply", "mag"),
      step("mag.ping", nil, "mag"),
      { origin = "engine", payload = json.encode { type = "event", from = "engine", body = { kind = "mag.ping" } } } }) do
    spec.receive_msg(entry)
  end
  local kinds = {}
  for _, line in ipairs(lines_to_mag()) do kinds[#kinds + 1] = line.body.kind end
  assert_eq(table.concat(kinds, ","), "mag.inspect,mag.build,mag.execute,graph.node.done,mag.deferred_reply")
end

local function test_mag_publications()
  local spec = mag_owner()
  local lines = { '{"ready":true}', json.encode { kind = "mag.hello", guide = "How to write MAG", factory_contracts = { { identity = "custom" } },
    factory_approvals = { custom = "safe" } } }
  local kinds = { "mag.actor_spawned", "custom.fire", "graph.node.cancel", "mag.actor_killed" }
  for _, kind in ipairs(kinds) do lines[#lines + 1] = json.encode { kind = kind, node_id = "node" } end
  for _, line in ipairs(lines) do spec.on_stdout(line) end
  local log = _test.bus_log()
  assert_eq(#log, #kinds + 1)
  local hello = json.decode(log[1].payload).body
  assert_eq(spec.guide(), "How to write MAG")
  assert_eq(hello.guide, nil)
  assert_eq(hello.factory_approvals[hello.factory_contracts[1].identity], "safe")
  for i, kind in ipairs(kinds) do
    local env = json.decode(log[i + 1].payload)
    assert_eq(env.from, "mag")
    assert_eq(env.body.kind, kind)
    assert_eq(env.body.node_id, "node")
  end
  for _, entry in ipairs(log) do spec.receive_msg(entry) end
  assert_eq(#lines_to_mag(), 0, "no echo")
end

local function test_a_bug_starting_the_lead_ends_it()
  reset()
  local lead = require("runtime.lead") {
    root = "/config", compiler = { module_roots = {} },
    session_id = function() error("cannot look up the session", 0) end,
  }
  local function hear(from, body)
    lead.receive_msg { origin = "step", payload = json.encode { from = from, type = "event", body = body } }
  end
  hear("sessions", { kind = "sessions.session_start" })
  local request = json.decode(_test.bus_log()[1].payload).body
  local ok, err = pcall(hear, "mag", { kind = "mag.loaded", in_reply_to = request.id, hash = "compiled" })
  assert(not ok and err == "cannot look up the session", tostring(err))
  hear("nefor-tui", { kind = "chat.input.submit", text = "Hello" })
  local log = _test.bus_log()
  assert_eq(#log, 3)
  for i = 2, 3 do
    local answer = json.decode(log[i].payload).body
    assert_eq(answer.kind, "lead.ended")
    assert(answer.message:find(err, 1, true))
  end
end

local tests = {
  { name = "lead_start", fn = test_a_bug_starting_the_lead_ends_it },
  { name = "mag_addressed_inputs", fn = test_mag_addressed_inputs },
  { name = "mag_live_inputs", fn = test_mag_live_inputs },
  { name = "mag_publications", fn = test_mag_publications },
  { name = "gate_invocation_is_bound_to_call_and_session", fn = test_gate_invocation_is_bound_to_call_and_session },
}

for _, t in ipairs(tests) do
  local ok, err = pcall(t.fn)
  if not ok then
    error("test '" .. t.name .. "' FAILED:\n" .. tostring(err), 0)
  end
end
