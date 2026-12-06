-- tests/lua/mag-kernel/activity_test.lua — per-actor busy/idle activity
-- events (plugins/mag/lua/mag-kernel/routing.lua wired the way init.lua does).
-- Driven from executor/tests/example_mag_kernel_test.rs.
--
-- The contract under test (actor-model.md, Activity): `mag.actor_busy` fires
-- at activation delivery, `mag.actor_idle` when that activation's completion
-- settles — sync return, async mag.complete emit, or a capability reply
-- resolving a pending completion — failed settles included, with `busy_ms`
-- spanning the window. Alternation is strict per actor. Covers:
--   (a) sync actors: busy/idle per activation, ready-before-first-busy wire
--       order, busy_ms from the injected clock, idle(upstream) before
--       busy(dependent) along a mag.Unit edge;
--   (b) async capability actors: busy at activation, NO idle while pending,
--       idle at the bus_response settle spanning the wait;
--   (c) async settle through a mag.complete emit;
--   (d) failed settles (routed and unrouted) still emit idle.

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

local function silent_log()
  local function noop() end
  return { info = noop, warn = noop, error = noop }
end

-- Stand up inventory + registry + routing + observer the way init.lua wires
-- them, plus a fake clock (h.clock.advance) injected as routing's now_ms and
-- a capturing bus sink (h.bus). Factories: name -> { declaration, make }.
local function harness(factories)
  local log = silent_log()
  local events = {}
  local bus = {}
  local now = { ms = 0 }
  local inv = inventory.new({ log = log })
  local reg = Registry.new()
  for _, f in pairs(factories) do
    local make = f.make
    local _, err = reg:register({
      declaration = f.declaration,
      construct = function(id, _params, emit, _deps)
        local inst = make(id, emit)
        inst.id = id
        emit({ kind = "mag.ready", from = id })
        return inst
      end,
    })
    assert_true(err == nil, "factory registers: " .. tostring(err))
  end
  local cap_seq = 0
  local topo
  local router = routing.new({
    inventory = inv,
    registry = reg,
    log = log,
    bus_emit = function(e) bus[#bus + 1] = e end,
    events = function(e) events[#events + 1] = e end,
    transform_route = function(actor, wire, arrival) topo:route(actor, wire, arrival) end,
    output_port = function(actor, wire) return topo:output_port(actor, wire) end,
    now_ms = function() return now.ms end,
    gen_id = function()
      cap_seq = cap_seq + 1
      return "cap-" .. tostring(cap_seq)
    end,
  })
  topo = Topology.new({ inventory = inv, semantic = nefor.semantic_type,
    dispatch = function(_, id, _, arrival) router:deliver(id, arrival) end,
    settle_result = function() end })
  inv.set_on_kill(function(id)
    router:dispatch_kill(id)
    router:forget(id)
  end)
  router:set_construct(function(record)
    return reg:construct(record.factory, record.id, record.params, router:emitter(record.id), {})
  end)
  local base_observer = observer.new({ inventory = inv, emit_event = function(e) events[#events + 1] = e end })
  local actors = {}
  local function descriptor(wire)
    if wire == "mag.Unit" then return { kind = "primitive", name = "Unit" } end
    return { kind = "named", name = wire,
      arguments = nefor.json.mark_array and nefor.json.mark_array({}) or {} }
  end
  local function endpoint(id) return { constructor = "ActorEndpoint", value = { id = id } } end
  local function port(id, wire, value_type)
    return { endpoint = endpoint(id), wire = wire, type = value_type,
      type_id = nefor.semantic_type.id(value_type) }
  end
  local function actor_spec(source, extra_outputs)
    local declaration = assert(reg:lookup(source.factory)).declaration
    local input_wire
    for _, value in pairs(declaration.inputs) do input_wire = value; break end
    local actor = { id = source.id, factory = source.factory, type_arguments = {}, params = {},
      input = port(source.id, input_wire, descriptor(input_wire)), outputs = {} }
    local output_wires = extra_outputs or {}
    for _, wire in ipairs(declaration.outputs or {}) do output_wires[wire] = true end
    for wire in pairs(output_wires) do actor.outputs[#actor.outputs + 1] = port(source.id, wire, descriptor(wire)) end
    return actor
  end
  local obs = {}
  function obs:apply(mod)
    mod = mod or {}
    local extra_outputs = {}
    for _, edge in ipairs(mod.routes or {}) do
      extra_outputs[edge.from] = extra_outputs[edge.from] or {}
      extra_outputs[edge.from][edge.wire] = true
    end
    local new_actors = {}
    for _, source in ipairs(mod.actors or {}) do
      local actor = actor_spec(source, extra_outputs[source.id])
      actors[actor.id] = actor
      new_actors[#new_actors + 1] = actor
    end
    local routes = {}
    for _, edge in ipairs(mod.routes or {}) do
      local actor = actors[edge.from]
      local output
      for _, candidate in ipairs(actor.outputs) do if candidate.wire == edge.wire then output = candidate end end
      routes[#routes + 1] = { id = edge.id or (edge.from .. ":" .. edge.wire .. ":" .. edge.to),
        from = output, to = actors[edge.to].input, transforms = {}, product_position = -1 }
    end
    local messages = {}
    for _, message in ipairs(mod.messages or {}) do
      local target = actors[message.to]
      messages[#messages + 1] = { to = target.input, semantic_type = target.input.type,
        semantic_type_id = target.input.type_id, transforms = {}, content = message.content }
    end
    local topology_mod = { actors = new_actors, routes = routes, messages = messages,
      nodes = {}, kills = mod.kills or {} }
    local state, topology_error = topo:preflight(topology_mod)
    assert_true(state ~= nil, "topology preflight: " .. tostring(topology_error))
    local result = base_observer:apply({ actors = new_actors, kills = mod.kills or {} })
    if not result.ok then return result end
    topo:install(topology_mod, state)
    for _, message in ipairs(messages) do topo:initial(message) end
    return result
  end
  return {
    inv = inv, router = router, obs = obs, topo = topo,
    events = events, bus = bus,
    clock = { advance = function(ms) now.ms = now.ms + ms end },
  }
end

local function events_for(h, id)
  local out = {}
  for _, e in ipairs(h.events) do
    if e.id == id and e.kind ~= "mag.firing" then out[#out + 1] = e end
  end
  return out
end

local function kinds_of(evts)
  local out = {}
  for i, e in ipairs(evts) do out[i] = e.kind end
  return out
end

-- ==================================================================
-- (a) sync actors: strict busy/idle alternation per activation, busy_ms from
-- the clock, ready before the first busy, idle(upstream) before
-- busy(dependent) along the mag.Unit dependency edge
-- ==================================================================

do
  local h
  h = harness({
    worker = {
      declaration = { approval = require("node-approval").inert("test node"),  name = "worker", params = {}, inputs = { input = "seed.In" }, outputs = {} },
      make = function()
        return { deliver = function()
          h.clock.advance(40)
          return "ok"
        end }
      end,
    },
    follower = {
      declaration = { approval = require("node-approval").inert("test node"),  name = "follower", params = {}, inputs = { input = "mag.Unit" }, outputs = {} },
      make = function()
        return { deliver = function() return "ok" end }
      end,
    },
  })

  local res = h.obs:apply({
    actors = {
      { id = "w", factory = "worker", type_arguments = {}, params = {} },
      { id = "f", factory = "follower", type_arguments = {}, params = {} },
    },
    routes = { { from = "w", wire = "mag.Unit", to = "f" } },
    messages = { { to = "w", content = { kind = "seed.In" } } },
  })
  assert_true(res.ok, "apply: " .. tostring(res.error))

  -- Wire order for w: spawned, ready (construction), busy, idle.
  local w = events_for(h, "w")
  local wk = kinds_of(w)
  assert_eq(wk[1], "mag.actor_spawned", "w: spawned first")
  assert_eq(wk[2], "mag.actor_ready", "w: ready at construction")
  assert_eq(wk[3], "mag.actor_busy", "w: busy at activation delivery, after ready")
  assert_eq(wk[4], "mag.actor_idle", "w: idle at the sync settle")
  assert_eq(w[4].busy_ms, 40, "w: busy_ms spans the deliver window")

  -- The dependent's busy follows the upstream's idle on the wire.
  local order = {}
  for _, e in ipairs(h.events) do
    if e.kind == "mag.actor_busy" or e.kind == "mag.actor_idle" then
      order[#order + 1] = e.kind .. ":" .. e.id
    end
  end
  assert_eq(order[1], "mag.actor_busy:w", "w goes busy first")
  assert_eq(order[2], "mag.actor_idle:w", "w settles before its dependent starts")
  assert_eq(order[3], "mag.actor_busy:f", "the mag.Unit edge fires f after w's idle")
  assert_eq(order[4], "mag.actor_idle:f", "f settles")

  -- A second activation is a fresh window: strict alternation, new busy_ms.
  h.obs:apply({ messages = { { to = "w", content = { kind = "seed.In" } } } })
  local wk2 = kinds_of(events_for(h, "w"))
  assert_eq(wk2[5], "mag.actor_busy", "w: the second activation opens a new window")
  assert_eq(wk2[6], "mag.actor_idle", "w: and settles it")
  assert_eq(#wk2, 6, "w: exactly one busy/idle pair per activation")
end

-- ==================================================================
-- (b) async capability actor: busy at activation, pending emits no idle, the
-- bus_response settle emits idle spanning the whole wait
-- ==================================================================

do
  local h = harness({
    caller = {
      declaration = { approval = require("node-approval").inert("test node"),  name = "caller", params = {}, inputs = { input = "seed.In" }, outputs = {} },
      make = function(id, emit)
        return {
          deliver = function(activation)
            if activation.kind == "reply" then
              return "ok"
            end
            emit({ kind = "capability.invoke", from = id, capability = "search", request = {}, ref = "r1" })
            return { status = "pending" }
          end,
        }
      end,
    },
  })

  h.obs:apply({
    actors = { { id = "c", factory = "caller", type_arguments = {}, params = {} } },
    messages = { { to = "c", content = { kind = "seed.In" } } },
  })

  local ck = kinds_of(events_for(h, "c"))
  assert_eq(ck[#ck], "mag.actor_busy", "a pending completion leaves the actor busy — no idle yet")

  -- The capability round-trip resolves the pending completion.
  h.clock.advance(250)
  assert_eq(h.bus[1].kind, "tool.invoke", "the capability request reached the bus")
  local claimed = h.router:bus_response({ id = h.bus[1].id, result = { hits = 3 } })
  assert_true(claimed, "the reply correlates to our request")

  local c = events_for(h, "c")
  assert_eq(c[#c].kind, "mag.actor_idle", "the reply settle emits idle")
  assert_eq(c[#c].busy_ms, 250, "busy_ms spans activation → reply settle")
end

-- ==================================================================
-- (c) async settle through a mag.complete emit (drain-flush shape)
-- ==================================================================

do
  local h = harness({
    deferred = {
      declaration = { approval = require("node-approval").inert("test node"),  name = "deferred", params = {}, inputs = { input = "seed.In" }, outputs = {} },
      make = function(id, emit)
        return {
          deliver = function() return { status = "pending" } end,
          finish = function() emit({ kind = "mag.complete", from = id }) end,
        }
      end,
    },
  })

  h.obs:apply({
    actors = { { id = "d", factory = "deferred", type_arguments = {}, params = {} } },
    messages = { { to = "d", content = { kind = "seed.In" } } },
  })
  local dk = kinds_of(events_for(h, "d"))
  assert_eq(dk[#dk], "mag.actor_busy", "deferred actor is busy while pending")

  h.clock.advance(70)
  h.router.instances["d"].finish()
  local d = events_for(h, "d")
  assert_eq(d[#d].kind, "mag.actor_idle", "the mag.complete ack settles the window")
  assert_eq(d[#d].busy_ms, 70, "busy_ms spans the deferred window")
end

-- ==================================================================
-- An opt-in actor takes complete inputs in FIFO order, one at a time.
do
  local delivered = {}
  local h = harness({
    serial = {
      declaration = {
        name = "serial", approval = require("node-approval").inert("test node"),
        queue_while_busy = true, inputs = { input = "seed.In" }, outputs = {},
      },
      make = function(_, emit)
        return {
          deliver = function(activation)
            if activation.kind == "reply" then
              assert_eq(activation.ref, "third", "capability reply reaches the pending activation")
              return "ok"
            end
            local label = activation.messages[1].message.label
            delivered[#delivered + 1] = label
            if label == "first" then return nil end
            if label == "third" then
              emit({ kind = "capability.invoke", capability = "test", ref = label })
              return { status = "pending" }
            end
            return "ok"
          end,
          finish = function() emit({ kind = "mag.complete" }) end,
        }
      end,
    },
  })
  assert_true(h.obs:apply({
    actors = { { id = "serial", factory = "serial" } },
    messages = {
      { to = "serial", content = { label = "first" } },
      { to = "serial", content = { label = "second" } },
      { to = "serial", content = { label = "third" } },
      { to = "serial", content = { label = "fourth" } },
    },
  }).ok, "install serial actor and send four inputs")
  assert_eq(table.concat(delivered, ","), "first", "later inputs are not delivered while the first runs")
  assert_eq(#h.bus, 0, "queued work has not started a capability")

  h.router.instances.serial.finish()
  assert_eq(table.concat(delivered, ","), "first,second,third",
    "synchronous second completion advances the FIFO; pending third pauses it")
  assert_eq(#h.bus, 1, "the third input started its capability")

  assert_true(h.router:bus_response({ id = h.bus[1].id, result = {} }), "the reply correlates")
  assert_eq(table.concat(delivered, ","), "first,second,third,fourth", "the reply releases the fourth input")
end

-- ==================================================================
-- (d) failed settles still emit idle — both the routed-failure path and the
-- unrouted escalation (mag.run_failed)
-- ==================================================================

do
  local h = harness({
    flaky = {
      declaration = { approval = require("node-approval").inert("test node"),  name = "flaky", params = {}, inputs = { input = "seed.In" }, outputs = { "flaky.Err" } },
      make = function()
        return { deliver = function()
          return { status = "failed", failure = "flaky.Err", value = { error = "boom" } }
        end }
      end,
    },
    catcher = {
      declaration = { approval = require("node-approval").inert("test node"),  name = "catcher", params = {}, inputs = { input = "flaky.Err" }, outputs = {} },
      make = function()
        return { deliver = function() return "ok" end }
      end,
    },
  })

  -- Routed failure: flaky.Err reaches the catcher, and flaky still idles.
  h.obs:apply({
    actors = {
      { id = "flaky", factory = "flaky", type_arguments = {}, params = {} },
      { id = "catch", factory = "catcher", type_arguments = {}, params = {} },
    },
    routes = { { from = "flaky", wire = "flaky.Err", to = "catch" } },
    messages = { { to = "flaky", content = { kind = "seed.In" } } },
  })
  local fk = kinds_of(events_for(h, "flaky"))
  assert_eq(fk[#fk], "mag.actor_idle", "a routed failed settle emits idle")

  -- Unrouted failure: the escalation (mag.run_failed) rides with an idle too.
  local h2 = harness({
    flaky = {
      declaration = { approval = require("node-approval").inert("test node"),  name = "flaky", params = {}, inputs = { input = "seed.In" }, outputs = { "flaky.Err" } },
      make = function()
        return { deliver = function()
          return { status = "failed", failure = "flaky.Err", value = { error = "boom" } }
        end }
      end,
    },
  })
  h2.obs:apply({
    actors = { { id = "solo", factory = "flaky", type_arguments = {}, params = {} } },
    messages = { { to = "solo", content = { kind = "seed.In" } } },
  })
  local sk = kinds_of(events_for(h2, "solo"))
  assert_eq(sk[#sk], "mag.actor_idle", "an unrouted failed settle emits idle")
  local escalated = false
  for _, e in ipairs(h2.events) do
    if e.kind == "mag.run_failed" and e.from == "solo" then escalated = true end
  end
  assert_true(escalated, "the unrouted failure still escalates as mag.run_failed")
end

print("mag-kernel activity_test: all cases passed")
