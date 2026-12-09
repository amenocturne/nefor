-- tests/lua/mag-kernel/observability_test.lua — unit tests for the mag-kernel
-- observability layer (observer.lua, and routing.lua's event +
-- output-persistence seams). Driven from executor/tests/example_mag_kernel_test.rs.
--
-- Covers the task's done-when list:
--   1. every apply in a scripted run is classified as applied / rejected /
--      no-op;
--   2. lifecycle events land on a stubbed emitter in order across the fold
--      (observer) and the delivery layer (routing: ready);
--   3. every actor's output lands via routing's persist_output, keyed by
--      arrival.

local inventory = require("inventory")
local Registry = require("registry")
local routing = require("routing")
local observer = require("observer")
local Topology = require("topology")

-- ------------------------------------------------------------------
-- assert helpers
-- ------------------------------------------------------------------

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

local function noop() end
local function silent_log()
  return { info = noop, warn = noop, error = noop }
end

local string_type = { kind = "primitive", name = "String" }

local function endpoint(id)
  return { constructor = "ActorEndpoint", value = { id = id } }
end

local function port(id, wire, value_type)
  return { endpoint = endpoint(id), wire = wire, type = value_type,
    type_id = nefor.semantic_type.id(value_type) }
end

local function actor_spec(id, factory, params, _, input_wire, output_wire)
  local actor = { id = id, factory = factory, type_arguments = {}, params = params or {},
    input = port(id, input_wire or "stub.In", string_type), outputs = {} }
  if output_wire ~= false then
    actor.outputs[1] = port(id, output_wire or "stub.Out", string_type)
  end
  return actor
end

local function typed_route(id, source, destination)
  return { id = id, from = source.outputs[1], to = destination.input,
    transforms = {}, product_position = -1 }
end

local function install_topology(topo, actors, routes, messages)
  local mod = { actors = actors or {}, routes = routes or {}, messages = messages or {},
    nodes = {}, kills = {} }
  local state, topology_error = topo:preflight(mod)
  assert_true(state ~= nil, "topology preflight: " .. tostring(topology_error))
  topo:install(mod, state)
end

-- ==================================================================
-- 1. every apply is classified as applied / rejected / no-op
-- ==================================================================

do
  local inv = inventory.new({ log = silent_log() })
  local outcomes = {}
  local obs = observer.new({ inventory = inv, emit_event = function(event)
    if event.kind:find("^mag%.modification_") then outcomes[#outcomes + 1] = event end
  end })

  local r1 = obs:apply({
    actors = {
      actor_spec("A", "worker", {}, { ["stub.Out"] = { { actor = "B", wire = "stub.Out" } } }),
      actor_spec("B", "worker", {}, {}),
    },
  })
  assert_true(r1.ok, "spawn A+B applies")

  local r2 = obs:apply({ actors = { actor_spec("A", "worker", {}, { ["stub.Out"] = { { actor = "B", wire = "stub.Out" } } }) } })
  assert_true(r2.ok, "duplicate spawn A is a no-op, not a rejection")

  local r3 = obs:apply({ kills = { "B" } })
  assert_true(r3.ok, "kill B applies")

  local r4 = obs:apply({ rules = {} })
  assert_true(not r4.ok, "an unsupported field is rejected")

  local r5 = obs:apply({ kills = { "B" } })
  assert_true(r5.ok, "kill-on-dead B is a no-op")

  assert_eq(#outcomes, 5, "one classification event per apply")
  assert_eq(outcomes[1].kind, "mag.modification_applied", "spawn is applied")
  assert_eq(outcomes[2].kind, "mag.modification_noop", "duplicate spawn is a no-op")
  assert_eq(outcomes[3].kind, "mag.modification_applied", "kill is applied")
  assert_eq(outcomes[4].kind, "mag.modification_rejected", "bad message is rejected")
  assert_eq(outcomes[5].kind, "mag.modification_noop", "kill-on-dead is a no-op")

  assert_eq(outcomes[1].spawned[1], "A", "applied event records the spawned ids")
  assert_eq(outcomes[2].noops[1].flavor, "duplicate-alive", "no-op event records the spawn flavor")
  assert_eq(outcomes[3].killed[1], "B", "applied kill event records the killed ids")
  assert_true(outcomes[4].error:find("rules are not a supported", 1, true) ~= nil,
    "rejected event carries the validator error")
  assert_eq(outcomes[5].noops[1].flavor, "already-dead", "kill-on-dead no-op flavor recorded")
end

-- ==================================================================
-- 2. lifecycle events — observed in order across fold + delivery
-- ==================================================================

do
  local events = {}
  local function emit_event(e)
    events[#events + 1] = e
  end

  local inv = inventory.new({ log = silent_log() })
  local reg = Registry.new()
  reg:register({
    declaration = { approval = require("node-approval").inert("test node"), 
      name = "worker",
      params = {},
      inputs = { input = "stub.In" },
      outputs = { "stub.Out" },
    },
    construct = function(id) return { id = id } end,
  })
  local topo
  local router = routing.new({
    inventory = inv,
    registry = reg,
    log = silent_log(),
    events = emit_event,
    transform_route = function(actor, wire, arrival) topo:route(actor, wire, arrival) end,
    output_port = function(actor, wire) return topo:output_port(actor, wire) end,
  })
  topo = Topology.new({ inventory = inv, semantic = nefor.semantic_type,
    dispatch = function(_, id, _, arrival) router:deliver(id, arrival) end,
    settle_result = function() end })
  inv.set_on_kill(function(id) router:kill(id) end)
  local obs = observer.new({ inventory = inv, emit_event = emit_event })

  -- Scripted run: start, spawn two, kill.
  obs:run_started({ run_id = "run-1", run_name = "demo" })
  local actor_a = actor_spec("A", "worker")
  local actor_b = actor_spec("B", "worker", nil, nil, "stub.Out")
  install_topology(topo, { actor_a, actor_b }, { typed_route("A-B", actor_a, actor_b) })
  obs:apply({ actors = { actor_a, actor_b } })

  obs:apply({ kills = { "B" } })

  local kinds = {}
  for i, e in ipairs(events) do
    kinds[i] = e.kind
  end
  local expected = {
    "mag.run_started",
    "mag.actor_spawned",
    "mag.actor_spawned",
    "mag.modification_applied",
    "mag.actor_killed",
    "mag.modification_applied",
  }
  assert_eq(#kinds, #expected, "exactly the scripted lifecycle events fired")
  for i, k in ipairs(expected) do
    assert_eq(kinds[i], k, string.format("event %d is %s", i, k))
  end

  -- Field-level checks on the payloads.
  assert_eq(events[2].id, "A", "first spawn is A (mod.actors order)")
  assert_eq(events[3].id, "B", "second spawn is B")
  assert_eq(events[5].id, "B", "kill event names the killed id")
  assert_eq(events[5].reason, "modification",
    "an in-run kill entry carries the default reason")
end

-- ==================================================================
-- 3. output persistence — every actor's output, keyed by arrival
-- ==================================================================

do
  -- An actor's declared output persists through routing, keyed by arrival.
  local persisted = {}
  local inv = inventory.new({ log = silent_log() })
  local reg = Registry.new()
  reg:register({
    declaration = { approval = require("node-approval").inert("test node"),  name = "worker", params = {}, inputs = { input = "stub.In" }, outputs = { "stub.Out" } },
    construct = function(id) return { id = id } end,
  })
  local topo
  local router = routing.new({
    inventory = inv,
    registry = reg,
    log = silent_log(),
    persist_output = function(node_id, output, ordinal)
      assert_eq(node_id, "W", "same ordinary actor")
      persisted[ordinal] = nefor.json.decode(nefor.json.encode(output))
      return { output_path = "/runs/test/nodes/" .. ordinal .. "/output.json" }
    end,
    transform_route = function(actor, wire, arrival) topo:route(actor, wire, arrival) end,
    output_port = function(actor, wire) return topo:output_port(actor, wire) end,
  })
  topo = Topology.new({ inventory = inv, semantic = nefor.semantic_type,
    dispatch = function(_, id, _, arrival) router:deliver(id, arrival) end,
    settle_result = function() end })

  local worker = actor_spec("W", "worker")
  install_topology(topo, { worker }, {})
  inv.apply({ actors = { worker } })
  local work = require("work").new({
    construct = function() return nil end,
    done = function(id, done) router:on_done(id, done) end,
    bus = function() end,
    observe = function() end,
    live = function(id)
      local record = inv.get(id)
      return record ~= nil and record.state == "alive"
    end,
    gen_id = nil,
  })
  router:set_host_for(function() return work end)
  local emit_w = work:emitter("W")
  emit_w({ kind = "stub.Out", from = "W", payload = "the-output" })

  emit_w({ kind = "stub.Out", from = "W", payload = "the-next-output" })

  assert_eq(#persisted, 2, "one write per occurrence on the same ordinary wire")
  assert_eq(persisted[1].arrival_id, "arrival:1", "first arrival")
  assert_eq(persisted[2].arrival_id, "arrival:2", "second arrival")
  assert_eq(persisted[2].payload, "the-next-output", "second occurrence retains its own bytes")
  assert_eq(persisted[1].payload, "the-output", "the persisted output is the emitted message")
  assert_eq(persisted[1].output_path, nil,
    "canonical persisted output is not mutated with projection metadata")

  -- Kernel-synthesized status types are NOT actor outputs and must not persist:
  -- apply_completion routes mag.Unit directly, bypassing the persistence seam.
  router:apply_completion("W", { status = "ok" })
  assert_eq(persisted[1].payload, "the-output",
    "mag.Unit completion did not overwrite the per-node output file")
end

-- ==================================================================
-- 4. the initial modification's seeds fire through lazy construction inside
-- the same observer-wrapped apply, which classifies it like every later one
-- ==================================================================

do
  local inv = inventory.new({ log = silent_log() })
  local reg = Registry.new()
  local delivered = {}
  reg:register({
    declaration = { approval = require("node-approval").inert("test node"),  name = "entry", params = {}, inputs = { input = "seed.In" }, outputs = {} },
    construct = function(id, _params, emit)
      local i = { id = id }
      i.deliver = function(activation)
        delivered[#delivered + 1] = activation.messages[1].message
        return "ok"
      end
      emit({ kind = "mag.ready", from = id })
      return i
    end,
  })
  local topo
  local router = routing.new({ inventory = inv, registry = reg, log = silent_log(),
    transform_route = function(actor, wire, arrival) topo:route(actor, wire, arrival) end,
    output_port = function(actor, wire) return topo:output_port(actor, wire) end })
  topo = Topology.new({ inventory = inv, semantic = nefor.semantic_type,
    dispatch = function(_, id, _, arrival) router:deliver(id, arrival) end,
    settle_result = function() end })
  local work = require("work").new({
    construct = function(record, emit) return reg:construct(record.factory, record.id, record.params, emit, {}) end,
    done = function(id, done) router:on_done(id, done) end,
    bus = function() end,
    observe = function() end,
    live = function(id)
      local record = inv.get(id)
      return record ~= nil and record.state == "alive"
    end,
    gen_id = nil,
  })
  router:set_host_for(function() return work end)
  inv.set_on_kill(function(id) router:kill(id) end)

  local applied = {}
  local obs = observer.new({ inventory = inv, emit_event = function(event)
    if event.kind == "mag.modification_applied" then applied[#applied + 1] = event end
  end })

  local entry_actor = actor_spec("entry", "entry", nil, nil, "seed.In", false)
  local typed_seed = { to = entry_actor.input, transforms = {}, semantic_type = string_type,
    semantic_type_id = nefor.semantic_type.id(string_type),
    content = { kind = "seed.In", value = "go", semantic_value = "go", payload = "go" } }
  install_topology(topo, { entry_actor }, {}, { typed_seed })
  local res = obs:apply({ actors = { entry_actor } })
  topo:initial(typed_seed)
  assert_true(res.ok, "the initial modification applies")
  assert_eq(#delivered, 1, "the seed constructed the entry actor and fired it")
  assert_eq(delivered[1].payload, "go", "seed payload delivered intact")

  assert_eq(#applied, 1, "the initial modification is classified as applied")
  assert_eq(applied[1].spawned[1], "entry", "the event records the spawned actor id")
end

-- ==================================================================
-- 5. generic interface data is owned and checked as serializable plain data
-- ==================================================================

do
  local plain_data = require("plain-data")
  local source = { text = "complete", null = nefor.json.decode("null"),
    list = nefor.json.decode("[]") }
  local owned, err = plain_data.owned(source, "fact")
  assert_eq(err, nil, "serializable generic data is accepted")
  assert_true(owned ~= source and owned.text == source.text, "interface data is copied on ownership")
  local invalid, invalid_error = plain_data.owned({ callback = function() end }, "fact")
  assert_eq(invalid, nil, "non-serializable generic data is rejected")
  assert_true(invalid_error:find("function values", 1, true) ~= nil,
    "serialization rejection identifies the invalid value")
end

-- ==================================================================
-- 6. kernel publishes each arrival once and firings reference arrival ids;
-- presentation aliases are deliberately absent from the shared interface
-- ==================================================================

do
  local events = {}
  local inv = inventory.new({ log = silent_log() })
  local reg = Registry.new()
  local declaration = { approval = require("node-approval").inert("test node"), 
    name = "endpoint-observed", params = {}, inputs = { named = "stub.In" }, outputs = { "stub.Out" },
  }
  reg:register({ declaration = declaration, construct = function(id, _, emit)
    local instance = { id = id }
    function instance.deliver(activation)
      emit({ kind = "stub.Out", from = id, value = activation.messages[1].message.value })
      return "ok"
    end
    emit({ kind = "mag.ready", from = id })
    return instance
  end })
  reg:register({
    declaration = { approval = require("node-approval").inert("test node"),  name = "observed-sink", params = {},
      inputs = { input = "stub.Out" }, outputs = {} },
    construct = function(id, _, emit)
      emit({ kind = "mag.ready", from = id })
      return { id = id, deliver = function(_) return "ok" end }
    end,
  })
  local topo
  local router = routing.new({ inventory = inv, registry = reg,
    events = function(e) events[#events + 1] = e end,
    transform_route = function(actor, wire, arrival) topo:route(actor, wire, arrival) end,
    output_port = function(actor, wire) return topo:output_port(actor, wire) end })
  topo = Topology.new({ inventory = inv, semantic = nefor.semantic_type,
    dispatch = function(_, id, _, arrival) router:deliver(id, arrival) end,
    settle_result = function() end })
  local work = require("work").new({
    construct = function(record, emit) return reg:construct(record.factory, record.id, record.params, emit, {}) end,
    done = function(id, done) router:on_done(id, done) end,
    bus = function() end,
    observe = function() end,
    live = function(id)
      local record = inv.get(id)
      return record ~= nil and record.state == "alive"
    end,
    gen_id = nil,
  })
  router:set_host_for(function() return work end)
  local actor_e = actor_spec("E", "endpoint-observed")
  local actor_d1 = actor_spec("D1", "observed-sink", nil, nil, "stub.Out", false)
  local actor_d2 = actor_spec("D2", "observed-sink", nil, nil, "stub.Out", false)
  local actors = { actor_e, actor_d1, actor_d2 }
  install_topology(topo, actors, {
    typed_route("E-D1", actor_e, actor_d1), typed_route("E-D2", actor_e, actor_d2),
  })
  inv.apply({ actors = actors })
  topo:initial({ to = actor_e.input, transforms = {}, semantic_type = string_type,
    semantic_type_id = nefor.semantic_type.id(string_type),
    content = { kind = "stub.In", value = "full-value", semantic_value = "full-value" } })
  local arrivals, firings = {}, {}
  for _, event in ipairs(events) do
    if event.kind == "mag.arrival" then arrivals[#arrivals + 1] = event end
    if event.kind == "mag.firing" then firings[#firings + 1] = event end
  end
  assert_eq(#arrivals, 2, "input and output payloads are each published once")
  assert_eq(#firings, 3, "source activation and both consumers each publish one firing")
  assert_eq(firings[1].arrivals[1].arrival_id, arrivals[1].arrival_id,
    "firing references the canonical input arrival")
  assert_eq(arrivals[2].wire, "stub.Out", "declared output wire is retained")
  assert_eq(arrivals[2].value.value, "full-value", "output fact is complete, not clipped")
  assert_eq(firings[2].arrivals[1].arrival_id, arrivals[2].arrival_id,
    "first fan-out consumer references the one output arrival")
  assert_eq(firings[3].arrivals[1].arrival_id, arrivals[2].arrival_id,
    "second fan-out consumer references the same output arrival")
  assert_true(arrivals[2].binding == nil, "shared facts contain no consumer alias")
end

print("mag-kernel observability_test: all cases passed")
