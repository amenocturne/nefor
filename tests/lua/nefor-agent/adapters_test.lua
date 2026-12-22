-- nefor-agent/adapters_test.lua — unit tests for the example's process
-- adapters: the OpenAI provider compositor, the gate invocation check and
-- the MAG actor.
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

local function assert_true(cond, msg)
  if not cond then
    error("assertion failed: " .. (msg or "condition was false"))
  end
end

local agentic_loop_mod = assert(require("libs.agentic-loop").new({
  current_session_id = function() return nil end,
  sessions_root = "/unused/sessions",
  cancel_workflow_request = function() end,
  provider = "ollama", tool_gate = "tool-gate",
  login_message = "Sign in to the configured provider before retrying.",
  lead_program = { source_dir = NEFOR_CONFIG_DIR or ".", entry = "agentic-loop/lead.mag" },
}, true))
local openai_provider  = require("libs.compositors.provider")

local function build_provider_chain(name, opts)
  opts = opts or {}
  opts.translator = require("openai-provider").translator
  opts.selected_provider = function() return agentic_loop_mod.model_snapshot().provider end
  opts.conversations = opts.conversations or {
    context = function()
      return { messages = {}, watermark = 0 }
    end,
    watermark = function() return 0 end,
  }
  local spec = openai_provider.spawn_spec(name, { "/bin/true" }, opts)
  return { from_plugin = spec.from_plugin, to_plugin = spec.to_plugin }
end

local function reset_loop()
  agentic_loop_mod._internals.reset()
end

local function test_openai_adapter_static_token_injects_auth_set_on_ready()
  reset()
  reset_loop()
  local ad = build_provider_chain("ollama", { static_token = "local" })
  ad.from_plugin({ {
    type = "event", from = "ollama",
    body = { kind = "ollama.hello" },
  } })
  -- hello + default republish: 1 send (broadcast). Strip those for the
  -- injection assertion.
  _test.calls_clear()

  ad.from_plugin({ {
    type = "event", from = "ollama",
    body = { kind = "ollama.ready" },
  } })

  -- The wrapper synthesizes a targeted send (auth.set to ollama) and
  -- drops the ready (no republish). Assert the targeted send is there.
  local injected
  for _, c in ipairs(_test.calls()) do
    if c.target == "ollama" then
      local d = json.decode(c.payload)
      if d and d.body and d.body.kind == "ollama.auth.set" then
        injected = d
      end
    end
  end
  assert_true(injected ~= nil, "auth.set targeted at ollama")
  assert_eq(injected.body.token, "local", "token carries static_token value")

  -- A second ready must not re-inject.
  _test.calls_clear()
  ad.from_plugin({ {
    type = "event", from = "ollama",
    body = { kind = "ollama.ready" },
  } })
  for _, c in ipairs(_test.calls()) do
    local d = json.decode(c.payload)
    assert_true(
      not (d and d.body and d.body.kind == "ollama.auth.set"),
      "second ready must not re-inject auth.set"
    )
  end
end

local function test_openai_adapter_no_static_token_skips_injection()
  reset()
  reset_loop()
  local ad = build_provider_chain("ollama")
  ad.from_plugin({ {
    type = "event", from = "ollama",
    body = { kind = "ollama.ready" },
  } })
  for _, c in ipairs(_test.calls()) do
    local d = json.decode(c.payload)
    assert_true(
      not (d and d.body and d.body.kind == "ollama.auth.set"),
      "no static_token → no injection"
    )
  end
end

local function test_providerless_effort_follows_current_provider_without_mutating_broadcast()
  reset()
  reset_loop()
  local ollama = build_provider_chain("ollama")
  local alternate = build_provider_chain("alternate")
  local function expect_route(body, target)
    _test.calls_clear()
    local env = { type = "event", from = "nefor-tui", body = body }
    local original_provider = body.provider
    ollama.to_plugin({ env })
    alternate.to_plugin({ env })
    assert_eq(body.provider, original_provider, "provider routing must not mutate the shared event")
    local calls = _test.calls()
    assert_eq(#calls, target and 1 or 0, "effort delivery count")
    if target then
      assert_eq(calls[1].target, target, "effort recipient")
      local delivered = json.decode(calls[1].payload).body
      assert_eq(delivered.kind, target .. ".reasoning.set")
      assert_eq(delivered.effort, body.effort)
    end
  end
  local implicit = { kind = "chat.reasoning.set", effort = "high" }
  expect_route(implicit, "ollama")
  agentic_loop_mod.set_model("alternate", "new-model")
  expect_route(implicit, "alternate")
  expect_route({ kind = "chat.reasoning.set", effort = "low", provider = "ollama" }, "ollama")
end

local function test_openai_followup_history_json_encodes_canonical_tool_arguments()
  local translator = require("openai-provider").translator("ollama")
  local raw_arguments = '{"intent":"inspect config"}'
  local request = translator.complete({ request_id = "followup-1" }, {
    messages = {
      { role = "user", content = "inspect config" },
      {
        role = "assistant", content = "",
        tool_calls = { { id = "call-1", name = "mag-apply", arguments = raw_arguments } },
      },
      { role = "tool", tool_call_id = "call-1",
        content = "mag-apply: file must be non-empty" },
    },
  })

  local arguments = request.messages[2].tool_calls[1]["function"].arguments
  local decoded = json.decode(arguments)
  assert_true(decoded ~= nil, "provider-bound assistant tool_call.arguments must always be valid JSON")
  assert_eq(decoded.intent, "inspect config",
    "canonical JSON-object arguments survive provider lowering")
  assert_eq(request.messages[3].content, "mag-apply: file must be non-empty",
    "the follow-up request preserves tool validation feedback")
end

local function test_gate_invocation_is_bound_to_call_and_session()
  local emitter = require("libs.chat-emitter")
  local body = {
    id = "gate-1", caller_id = "scope/cap-1", from = "worker", approval_policy = "Default",
    invocation = {
      session_id = "session", run_id = "parent", run_scope = "scope", actor_id = "worker",
      capability_id = "scope/cap-1", principal = "subagent", creator_policy = "ReadOnly",
    },
  }
  local accepted = assert(emitter.validate_gate_invocation(body, "session"))
  assert_eq(accepted.creator_policy, "ReadOnly")
  assert_eq(accepted.run_id, "parent")
  assert_eq(emitter.validate_gate_invocation(body, "stale"), nil)
  body.caller_id = "scope/cap-2"
  assert_eq(emitter.validate_gate_invocation(body, "session"), nil)
end

-- The MAG actor speaks JSON lines to its process: `{ from, body }` in, bare
-- bodies out. It reads the bus itself.
local function mag_owner()
  reset()
  return require("runtime.mag-transport")({ "mag-plugin" }, {
    private_tool_transport = { wire_open = function() return true end, close_wire = function() end },
    settlement_ingress = { publish = function() return false end },
  })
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
  local function row(body, historical)
    return { origin = "step", historical = historical,
      payload = json.encode { from = "worker", type = "event", body = body } }
  end
  local done = { kind = "graph.node.done", node_id = "node", firing_id = "fire", run_id = "run",
    output = { wire = "example", value = 42 } }
  -- Rows from before MAG is ready still reach it, in order; seeded rows never do.
  for _, entry in ipairs({ row(done, true), row({ kind = "mag.execute" }, true), row { kind = "mag.host.input" } }) do
    spec.receive_msg(entry, true)
  end
  spec.from_plugin_lines({ '{"ready":true}' })
  for _, entry in ipairs({ row { kind = "graph.node.signal" }, row(done), row { kind = "mag.interrupt_run" },
      row { kind = "mag.kill_run" }, row(done, true), row { kind = "mag.signal_node" } }) do
    spec.receive_msg(entry)
  end
  local kinds = {}
  for _, line in ipairs(lines_to_mag()) do
    assert_eq(line.from, "worker")
    kinds[#kinds + 1] = line.body.kind
    if line.body.kind == done.kind then assert_eq(line.body.output.value, 42) end
  end
  assert_eq(table.concat(kinds, ","), "mag.host.input,graph.node.done,mag.interrupt_run,mag.kill_run,mag.signal_node")
end

local function test_mag_addressed_inputs()
  local spec = mag_owner()
  local function step(kind, target, from)
    local event = { type = "event", from = from or "agentic-loop", body = { kind = kind } }
    return { origin = "step", target = target, payload = json.encode(event) }
  end
  local historical = step("mag.execute", "mag")
  historical.historical = true
  for _, entry in ipairs({ step("mag.load", "other"), step("mag.build", "mag"), step("mag.execute", "mag"),
      step("mag.kill_run", "other"), step("graph.node.done"), step("mag.host.input", "mag"), historical,
      step("mag.ping", nil, "mag"),
      { origin = "engine", payload = json.encode { type = "event", from = "engine", body = { kind = "mag.ping" } } } }) do
    spec.receive_msg(entry)
  end
  local kinds = {}
  for _, line in ipairs(lines_to_mag()) do kinds[#kinds + 1] = line.body.kind end
  assert_eq(table.concat(kinds, ","), "mag.build,mag.execute,graph.node.done,mag.host.input")
end

local function test_mag_publications()
  local spec = mag_owner()
  local lines = { '{"ready":true}', json.encode { kind = "mag.hello", factory_contracts = { { identity = "custom" } },
    factory_approvals = { custom = "safe" } } }
  local kinds = { "mag.actor_spawned", "custom.fire", "graph.node.signal", "graph.node.cancel", "mag.actor_killed" }
  for _, kind in ipairs(kinds) do lines[#lines + 1] = json.encode { kind = kind, node_id = "node" } end
  spec.from_plugin_lines(lines)
  local log = _test.bus_log()
  assert_eq(#log, #kinds + 1)
  local hello = json.decode(log[1].payload).body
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

local tests = {
  { name = "mag_addressed_inputs", fn = test_mag_addressed_inputs },
  { name = "mag_live_inputs", fn = test_mag_live_inputs },
  { name = "mag_publications", fn = test_mag_publications },
  { name = "gate_invocation_is_bound_to_call_and_session", fn = test_gate_invocation_is_bound_to_call_and_session },
  { name = "providerless_effort_follows_current_provider_without_mutating_broadcast", fn = test_providerless_effort_follows_current_provider_without_mutating_broadcast },
  { name = "openai_adapter_static_token_injects_auth_set_on_ready", fn = test_openai_adapter_static_token_injects_auth_set_on_ready },
  { name = "openai_adapter_no_static_token_skips_injection", fn = test_openai_adapter_no_static_token_skips_injection },
  { name = "openai_followup_history_json_encodes_canonical_tool_arguments", fn = test_openai_followup_history_json_encodes_canonical_tool_arguments },
}

for _, t in ipairs(tests) do
  local ok, err = pcall(t.fn)
  if not ok then
    error("test '" .. t.name .. "' FAILED:\n" .. tostring(err), 0)
  end
end
