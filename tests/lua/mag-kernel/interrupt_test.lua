-- tests/lua/mag-kernel/interrupt_test.lua — the graceful-interrupt core (W1).
--
-- Driven from `executor/tests/example_mag_kernel_test.rs` (same bare-VM harness
-- as routing_test.lua). Exercises routing.lua's `interrupt` over a real
-- run-tool → tool-result → sink constellation with the actual factories bound
-- through the construct hook:
--
--   * an interrupt settles the in-flight capability correlation as a FAILED
--     reply "interrupted by user", routes it through run-tool → tool-result
--     (so the model sees a `[tool error] interrupted by user` turn), and emits
--     a `tool.cancel` for the open correlation so the real work stops. The run
--     context stays alive and its actors are untouched (no kills).
--   * a run with NOTHING in flight interrupts cleanly (settles 0, emits no
--     tool.cancel).

local inventory = require("inventory")
local Registry  = require("registry")
local routing   = require("routing")
local Topology  = require("topology")
local run_tool  = require("factories.run-tool")
local tool_res  = require("factories.tool-result")

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format(
      "assertion failed: %s\n  expected: %s\n  actual:   %s",
      msg or "values differ", tostring(expected), tostring(actual)), 2)
  end
end

local function assert_true(cond, msg)
  if not cond then error("assertion failed: " .. (msg or "(no message)"), 2) end
end

local function noop_logger()
  local function sink() return function() end end
  return { info = sink(), warn = sink(), error = sink() }
end

local function find_kind(msgs, kind)
  for _, m in ipairs(msgs) do
    if m.kind == kind then return m end
  end
  return nil
end

local function endpoint(id) return {constructor="ActorEndpoint",value={id=id}} end
local function port(id, wire, descriptor)
  return {endpoint=endpoint(id),wire=wire,type=descriptor,type_id=nefor.semantic_type.id(descriptor)}
end
local function route(id, from, to)
  return {id=id,from=from,to=to,transforms={}}
end

-- A run-scoped router with the REAL factories, wired the way init.lua wires a
-- run context: registry:construct as the lazy-construction hook, kill through
-- the fold (router:kill), and capturing bus/events sinks. `sink` is
-- a tiny capture factory standing in for the terminal node so ProviderInput is
-- observable.
local function harness()
  local log = noop_logger()
  local bus = {}
  local events = {}
  local captured_provider_input = {}

  local reg = Registry.new()
  reg:register({ declaration = run_tool.declaration, construct = run_tool.construct })
  reg:register({ declaration = tool_res.declaration, construct = tool_res.construct })
  reg:register({
    declaration = { approval = require("node-approval").inert("test node"), 
      name = "capture-sink",
      inputs = { input = "generic-provider.ProviderOut" },
      outputs = {},
      signals = {},
    },
    construct = function(id, _params, emit)
      emit({ kind = "mag.ready", from = id })
      return {
        id = id,
        deliver = function(activation)
          local m = ((activation.messages or {})[1] or {}).message
          captured_provider_input[#captured_provider_input + 1] = m
          return { status = "ok" }
        end,
      }
    end,
  })

  local inv = inventory.new({ log = log, registry = reg })
  local seq = 0
  local topo
  local router = routing.new({
    inventory = inv,
    registry = reg,
    log = log,
    events = function(e) events[#events + 1] = e end,
    transform_route = function(actor, wire, arrival) topo:route(actor, wire, arrival) end,
    output_port = function(actor, wire) return topo:output_port(actor, wire) end,
  })
  topo = Topology.new({
    inventory = inv,
    semantic = nefor.semantic_type,
    dispatch = function(_, id, _, arrival) router:deliver(id, arrival) end,
    settle_result = function() return true end,
  })
  local work = require("work").new({
    construct = function(record, emit) return reg:construct(record.factory, record.id, record.params, emit, {}) end,
    done = function(id, done) router:on_done(id, done) end,
    bus = function(env) bus[#bus + 1] = env end,
    observe = function(e) events[#events + 1] = e end,
    live = function(id)
      local record = inv.get(id)
      return record ~= nil and record.state == "alive"
    end,
    gen_id = function() seq = seq + 1; return "r1/cap-" .. seq end,
  })
  router:set_host_for(function() return work end)
  inv.set_on_kill(function(id) router:kill(id) end)

  -- run-tool --ToolHandle--> tool-result --ProviderInput--> the explicit
  -- fixture consumer. Routes are v4 top-level typed edges, not actor.routes.
  local function named(name)
    local arguments = nefor.json.mark_array and nefor.json.mark_array({}) or {}
    return {kind="named",name=name,arguments=arguments}
  end
  local tool_calls = named("nefor.wire.ToolCalls")
  local tool_handle = named("nefor.wire.ToolHandle")
  local provider_input = named("nefor.contracts.ProviderInput")
  local rt_in = port("rt","generic-tool.ToolCalls",tool_calls)
  local rt_out = port("rt","generic-tool.ToolHandle",tool_handle)
  local tr_in = port("tr","generic-tool.ToolHandle",tool_handle)
  local tr_out = port("tr","generic-provider.ProviderOut",provider_input)
  local cap_in = port("cap","generic-provider.ProviderOut",provider_input)
  local modification = {
    actors = {
      {id="rt",factory="run-tool",type_arguments={},params={tools = nefor.json.mark_array({}), tool_approval_policy = { constructor = "Default" }},input=rt_in,outputs={rt_out}},
      {id="tr",factory="tool-result",type_arguments={},params={},input=tr_in,outputs={tr_out}},
      {id="cap",factory="capture-sink",type_arguments={},params={},input=cap_in,outputs={}},
    },
    routes = {route("rt-tr",rt_out,tr_in),route("tr-cap",tr_out,cap_in)},
    messages = {}, nodes = {}, kills = {},
  }
  local state, topology_error = topo:preflight(modification)
  assert_true(state ~= nil, "typed topology preflights: " .. tostring(topology_error))
  topo:install(modification, state)
  local actor_modification = {actors=modification.actors,messages={},kills={}}
  local res = inv.apply(actor_modification)
  assert_true(res.ok, "constellation applies: " .. tostring(res.error))

  return {
    inv = inv, router = router, work = work, bus = bus, events = events,
    provider_input = captured_provider_input,
  }
end

-- ==================================================================
-- interrupt settles the in-flight tool call as a failed reply, routing it
-- through run-tool → tool-result → sink, and cancels the real work
-- ==================================================================

do
  local h = harness()

  -- Fire a ToolCalls into run-tool: it constructs, emits one capability.invoke
  -- (correlation opened, minted id on the bus), and defers.
  local rt_input = h.inv.get("rt").input
  h.router:fire("rt", require("typed-value").initial({ arrival_id = "arrival:test", from = "llm",
    type_id = rt_input.type_id, type = rt_input.type, constructor_id = rt_input.type_id,
    protocol_wire = rt_input.wire, payload = {
    value = { request_local_tools = {}, calls = { { id = "call-1", name = "shell.script",
      args = { script = "sleep 10", cwd = ".", timeout = { present = false, milliseconds = 0 } } } } },
  } }))
  local invoke = find_kind(h.bus, "tool.invoke")
  assert_true(invoke ~= nil, "run-tool put a tool.invoke on the bus")
  local req_id = invoke.id
  assert_eq(req_id, "r1/cap-1", "the correlation id is the minted, scoped request id")

  -- Interrupt the run.
  local settled = h.work:interrupt("interrupted by user")
  assert_eq(settled, 1, "exactly the one in-flight correlation was settled")

  -- 1. real termination: a tool.cancel for the open correlation went on the bus.
  local cancel = find_kind(h.bus, "tool.cancel")
  assert_true(cancel ~= nil, "interrupt emits a tool.cancel for the open correlation")
  assert_eq(cancel.id, req_id, "the cancel targets the in-flight correlation id")

  -- 2. synthetic settle routed through run-tool → tool-result → sink as a
  --    failed tool result the model can read.
  assert_eq(#h.provider_input, 1, "the interrupted result reached the sink as one ProviderInput turn")
  local turn = h.provider_input[1]
  local messages = turn.value.content
  assert_eq(#messages, 1, "one prepared tool message for the interrupted call")
  assert_eq(messages[1].role, "tool", "the interrupted result is a tool-role turn")
  assert_eq(messages[1].content, nil, "the raw error is not duplicated as tool message content")
  assert_eq(messages[1].error, "interrupted by user", "the raw failure is preserved")

  -- 3. the run stays alive: its actors were never killed.
  assert_eq(h.inv.state_of("rt"), "alive", "run-tool is not killed by the interrupt")
  assert_eq(h.inv.state_of("tr"), "alive", "tool-result is not killed by the interrupt")

  -- 4. the correlation is now closed: a second interrupt settles nothing.
  assert_eq(h.work:interrupt("interrupted by user"), 0,
    "the settled correlation is closed; a re-interrupt is a clean no-op")
end

-- ==================================================================
-- a run with nothing in flight interrupts cleanly (settles 0, no cancel)
-- ==================================================================

do
  local h = harness()
  local settled = h.work:interrupt("interrupted by user")
  assert_eq(settled, 0, "no open correlations → nothing to settle")
  assert_true(find_kind(h.bus, "tool.cancel") == nil, "no tool.cancel when nothing is in flight")
  assert_eq(#h.provider_input, 0, "no tool result routed when nothing was interrupted")
end

print("mag-kernel interrupt_test: all assertions passed")
