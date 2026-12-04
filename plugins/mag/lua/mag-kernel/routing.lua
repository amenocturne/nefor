-- plugins/mag/lua/mag-kernel/routing.lua — everything between an actor's output and
-- its destination (task: routing, correlation, lazy construction).
--
-- Actors are bus-unaware (actor-model.md): the kernel is their entire world.
-- This module is that world's delivery layer. It composes three primitives —
-- the inventory (lifecycle + routes), the firing machine (firing.lua, input
-- contracts), and correlation (correlation.lua, capability request/response)
-- — into the id-signed message flow:
--
--   * Id-signed delivery. Every outbound message an instance emits carries its
--     actor id; the kernel routes it by looking up the *sender's*
--     installed top-level typed routes and anonymous transformations.
--   * Firing by input contract. A delivered message feeds the destination's
--     firing machine; single fires per message, union on any, product on a
--     complete sender-bound set (per-slot FIFO). Partial product inputs buffer
--     in the machine's slots — a registered spec accepts messages whether or
--     not its instance exists yet. One assembled activation per complete set
--     reaches the instance.
--   * Lazy construction. The instance is built at the actor's FIRST assembled
--     activation (actor-model.md, Lifecycle): activate calls the injected
--     construct hook, the factory confirms with its `mag.ready` emit (surfaced
--     as `mag.actor_ready` — "began work"), and the activation is delivered
--     immediately after. An actor whose contract is never satisfied never
--     constructs.
--   * Kernel-emitted status types. On an activation's successful completion the
--     kernel emits `mag.Unit` along that actor's `mag.Unit` routes; on a
--     suffered failure, the failure-typed output. A factory never returns
--     these and need not know a dependency edge exists (docs/ir.md, Firing).
--   * Capability correlation. A `capability.invoke` emit goes out on the
--     injected bus with a kernel-minted request id; the matching `tool.result`
--     routes back to the requesting actor as a reply activation.
--   * Kill drops the instance, the firing slots, and any correlations. A kill
--     before construction just drops the spec — no instance exists, so no
--     final kill message is delivered.
--
-- ── the kernel ⇄ factory-instance contract (flagged; primitive tasks build on
--    this) ──────────────────────────────────────────────────────────────────
--
-- Kernel → actor: the instance exposes `deliver(activation) -> completion`.
--   activation is one of
--     graph  : { shape = "single"|"union"|"product",
--                messages = { { from, tag, message }, ... } }
--     reply  : { kind = "reply", ref = <opaque>, result = <r>, error = <e> }
--   completion is
--     "ok" | { status = "ok" }              → kernel emits mag.Unit
--     { status = "failed", failure = <tag>, value = <v> } → kernel emits <tag>
--     nil | { status = "pending" }          → deferred (async capability path);
--                                              completion arrives later as a
--                                              mag.complete / mag.failed emit
--
-- Actor → kernel: the instance emits id-signed messages through the emitter
--   this module hands the factory (M:emitter). Reserved kinds are intercepted;
--   everything else is a declared output routed by type:
--     { kind = "mag.ready", from }                          — readiness confirm
--     { kind = "capability.invoke", from, capability, request, ref } — request
--     { kind = "mag.busy", from }                           — start activity
--     { kind = "mag.complete", from }                       — async success
--     { kind = "mag.failed", from, failure, value }         — async failure
--     { kind = "<declared output tag>", from, ... }         — routed output
--
-- The host bus surface does not exist yet: `bus_emit` is dependency-injected
-- (init.lua passes a documented stub; tests pass a capturing sink), so these
-- modules stay pure and unit-testable in a bare Lua VM.

local firing = require("firing")
local correlation = require("correlation")
local kinds = require("kinds")
local tool_protocol = require("nefor.tool_protocol")
local approval = require("nefor.tool_approval")
local graph_protocol = require("nefor.graph_protocol")
local typed_value = require("typed-value")
local plain_data = require("plain-data")

local model_context = require("libs.model-context")

local M = {}
M.__index = M

-- Reserved emit kinds (namespaced, so they never collide with a factory's
-- fully-qualified declared output tags). The canonical spellings live in
-- kinds.lua; only capability.invoke stays local (a bus-bound request kind, not
-- part of the reserved actor lifecycle vocabulary).
local READY = kinds.ready
local UNIT = kinds.Unit
local CAP_INVOKE = "capability.invoke"
local BUSY = kinds.busy
local COMPLETE = kinds.complete
local FAILED = kinds.failed
-- The sink's terminal run-complete signal (factories/sink.lua). Intercepted
-- here so it reaches the control plane as a lifecycle event rather than routing
-- nowhere (the sink declares no outputs).
local RUN_COMPLETE = kinds.RunComplete

local DYNAMIC_LIST = "nefor.dynamic.DynamicList"

local function dynamic_item_type(descriptor)
  if type(descriptor) == "table" and descriptor.kind == "named"
      and descriptor.name == DYNAMIC_LIST and type(descriptor.arguments) == "table"
      and #descriptor.arguments == 1 then
    return descriptor.arguments[1]
  end
  return nil
end

local function noop() end

function M.new(opts)
  opts = opts or {}
  local log = opts.log or {}
  local self = setmetatable({
    inventory = assert(opts.inventory, "routing needs an inventory"),
    registry = assert(opts.registry, "routing needs a registry"),
    -- Injected host bus seam. Kept pure by injection: init.lua wires a stub
    -- until the host bus lands; tests pass a capturing sink.
    bus_emit = opts.bus_emit or noop,
    -- Authoritative run-context provenance for capability invocations. The
    -- context owns run/session/scope identity; routing contributes actor and
    -- the freshly minted capability id without parsing either opaque value.
    invocation_provenance = opts.invocation_provenance,
    deferred_replies = {},
    -- Injected lifecycle-event sink (observer.lua's EVENTS set) and per-node
    -- output persistence sink. Both default to no-ops so routing stays pure and
    -- unit-testable; init.lua wires the real emitter and an output-persistence-
    -- backed writer, tests pass capturing stubs.
    events = opts.events or noop,
    persist_output = opts.persist_output or noop,
    defer_feedback = opts.defer_feedback,
    observe_output = opts.observe_output or noop,
    transform_route = opts.transform_route,
    output_port = opts.output_port,
    record_image_binding = opts.record_image_binding,
    settle_result = opts.settle_result or function(id, result, persist_result, persisted)
      (opts.events or noop)(graph_protocol.run_complete {
        from = id,
        result = result,
        persisted = persisted == true or persist_result ~= nil,
      })
      return true
    end,
    -- Injected clock for the busy-window stamps (mag.actor_idle's busy_ms).
    -- init.lua wires the host's nefor.now_ms; pure unit tests pass a fake or
    -- take the zero default.
    now_ms = opts.now_ms or function()
      return 0
    end,
    log = {
      info = (log.info) or noop,
      warn = (log.warn) or noop,
      error = (log.error) or noop,
    },
    correlation = correlation.new(opts.gen_id),
    -- Lazy-construction hook: fn(record) -> instance | nil, err. init.lua
    -- wires registry:construct with the kernel-injected deps; activate calls
    -- it at an actor's first assembled activation (set_construct).
    construct = opts.construct,
    instances = {}, -- id -> instance handle (with :deliver)
    machines = {}, -- id -> { port -> firing machine }
    ready = {}, -- id -> true once the factory confirmed ready
    busy = {}, -- id -> busy-since stamp while an activation window is open
    activation_queues = {}, -- id -> FIFO of assembled activations for an opt-in actor
    signaling = {}, -- id -> true while a signal handler (kill/drain) is running
    generations = {}, -- id -> emitter generation currently authorized to speak
    dynamic_streams = {}, -- actor -> wire -> ordered DynamicList protocol state
    published_arrivals = {}, -- arrival id -> true once its payload became a bus fact
    type_declarations = {}, -- stable id -> immutable artifact descriptor
    arrival_seq = 0,
    firing_seq = 0,
  }, M)
  return self
end


function M:register_type_declarations(declarations)
  for id, descriptor in pairs(declarations or {}) do
    self.type_declarations[id] = descriptor
  end
end

-- Register the constructed instance for an id. activate binds through here
-- after the construct hook returns; tests bind stub instances directly.
function M:bind(id, instance)
  self.instances[id] = instance
end

-- Register (or replace) the lazy-construction hook after wiring, breaking the
-- construction-order cycle (the hook needs the router's emitter; the router
-- needs the hook).
function M:set_construct(fn)
  self.construct = fn
end

-- The outbound sink for one actor id — its entire world for emitting
-- (actor-model.md). Hand this to a factory's construct as `emit`.
function M:emitter(id)
  local generation = (self.generations[id] or 0) + 1
  self.generations[id] = generation
  return function(message, observation, discard_tool_batch)
    self:on_emit(id, message, generation, observation, discard_tool_batch)
  end
end

function M:publish_arrival(arrival)
  if self.published_arrivals[arrival.arrival_id] then return end
  self.published_arrivals[arrival.arrival_id] = true
  local metadata = plain_data.copy(arrival.control_metadata)
  if metadata and metadata.task_occurrence ~= nil then
    metadata.task_occurrence = nil
    if next(metadata) == nil then metadata = nil end
  end
  self.events(graph_protocol.arrival {
    arrival_id = arrival.arrival_id,
    from = arrival.from,
    edge_id = arrival.edge_id,
    wire = arrival.protocol_wire,
    semantic_type_id = arrival.type_id,
    semantic_type = plain_data.copy(arrival.type),
    constructor_id = arrival.constructor_id,
    value = plain_data.copy(arrival.observation or arrival.payload),
    control_metadata = metadata,
  })
end

function M:publish_firing(id, activation)
  self.firing_seq = self.firing_seq + 1
  activation.firing_id = "firing:" .. tostring(self.firing_seq)
  local arrivals = {}
  for index, message in ipairs(activation.messages or {}) do
    local arrival = message.arrival
    if arrival then
      arrivals[index] = {
        arrival_id = arrival.arrival_id,
        edge_id = arrival.edge_id,
        wire = arrival.protocol_wire,
      }
    end
  end
  self.events(graph_protocol.firing {
    id = id,
    firing_id = activation.firing_id,
    port = activation.observed_port,
    shape = activation.shape,
    arrivals = arrivals,
  })
end

-- Dispatch one emitted, id-signed message. Reserved kinds are intercepted;
-- any other kind is a declared output routed by the sender's routes.
function M:on_emit(id, message, generation, observation, discard_tool_batch, reject_deferred)
  message = message or {}
  local kind = message.kind
  local actor = self.inventory.get(id)
  local current_generation = self.generations[id]
  local dead = not actor or actor.state ~= "alive"
  local signal_bus_envelope = self.signaling[id] and kind ~= READY
    and kind ~= CAP_INVOKE and kind ~= BUSY and kind ~= COMPLETE and kind ~= FAILED
    and kind ~= RUN_COMPLETE
  local terminal_control_signal = kind == RUN_COMPLETE
  if generation ~= nil and not terminal_control_signal
      and (generation ~= current_generation or (dead and not signal_bus_envelope)) then
    self.events(graph_protocol.emission_ignored {
      from = id,
      message_kind = kind,
      reason = generation ~= current_generation and "stale_generation" or "actor_dead",
      generation = generation,
      current_generation = current_generation,
    })
    return false
  end
  if kind == READY then
    self:on_ready(id)
  elseif kind == CAP_INVOKE then
    self:on_capability_invoke(id, message)
  elseif kind == "capability.cancel" then
    self:cancel_capabilities(id, message)
  elseif kind == "mag.idle" then
    self:apply_completion(id, { status = "idle" })
  elseif kind == BUSY then
    self:mark_busy(id)
  elseif kind == COMPLETE then
    self:apply_completion(id, { status = "ok" })
  elseif kind == FAILED then
    self:apply_completion(id, { status = "failed", failure = message.failure, value = message.value })
  elseif kind == RUN_COMPLETE then
    self:on_run_complete(id, message)
  elseif self.signaling[id] == "kill" or (self.signaling[id] and not (self.output_port and self.output_port(id, kind))) then
    -- Final non-reserved envelopes from a signal handler are capability-bus
    -- traffic, not declared graph outputs. Bypass route_output while the
    -- instance remains bound; dispatch_kill removes it only afterward.
    self.bus_emit(message)
  else
    -- A declared output: persist it to the sender's per-node file (the control
    -- plane reads outputs by path) before routing it downstream. Kernel-
    -- synthesized status types (mag.Unit / failures) go out via apply_completion,
    -- not here, so only real actor outputs are persisted.
    local fields, arrival_error = self:factory_output_fields(id, kind, message)
    if not fields then
      self.log.error(arrival_error)
      self.events(graph_protocol.run_failed {
        from = id,
        failure = "typed-output",
        error = arrival_error,
      })
      return
    end
    fields.observation = observation
    fields.discard_tool_batch = discard_tool_batch
    self:route_output(id, kind, message, fields, reject_deferred)
  end
end

function M:next_arrival_id()
  self.arrival_seq = self.arrival_seq + 1
  return "arrival:" .. tostring(self.arrival_seq), self.arrival_seq
end

function M:factory_output_fields(id, wire, payload)
  local actor = self.inventory.get(id)
  local endpoint = nil
  for _, output in ipairs((actor and actor.outputs) or {}) do
    if output.wire == wire then
      if endpoint then
        return nil, string.format(
          "actor '%s' emitted ambiguous output wire '%s'", tostring(id), tostring(wire))
      end
      endpoint = output
    end
  end
  if not endpoint and actor and #(actor.outputs or {}) == 0 then
    endpoint = {
      type_id = tostring(wire),
      type = { kind = "named", name = "legacy." .. tostring(wire), arguments = {} },
    }
  end
  if endpoint and (type(endpoint.type_id) ~= "string" or type(endpoint.type) ~= "table") then
    endpoint = {
      type_id = tostring(wire),
      type = { kind = "named", name = "legacy." .. tostring(wire), arguments = {} },
    }
  end
  if not endpoint or type(endpoint.type_id) ~= "string" or type(endpoint.type) ~= "table" then
    return nil, string.format(
      "actor '%s' emitted undeclared typed output wire '%s'", tostring(id), tostring(wire))
  end
  local actual_type = endpoint.type
  local actual_type_id = endpoint.type_id
  local constructor_id = nil
  local semantic_value = payload.semantic_value
  if semantic_value == nil then semantic_value = payload.value end
  local routed_value = payload.value
  local constructor_payload = nil
  if endpoint.type.kind == "adt" then
    local wrapped = type(payload.value) == "table" and payload.value or nil
    local constructor = wrapped and wrapped.constructor or nil
    local host = nefor and nefor.semantic_type
    if type(constructor) ~= "string" or type(host) ~= "table"
        or type(host.constructor) ~= "function" then
      return nil, string.format(
        "actor '%s' emitted an ADT without a canonical constructor", tostring(id))
    end
    local ok, selected = pcall(host.constructor, endpoint.type, constructor)
    if not ok or type(selected) ~= "table" then
      return nil, string.format(
        "actor '%s' emitted constructor '%s' outside its declared ADT",
        tostring(id), tostring(constructor))
    end
    constructor_id = selected.id
    constructor_payload = selected.payload
  end
  local dynamic_item = dynamic_item_type(constructor_payload or actual_type)
  if actor.semantic_strict then
    local host = nefor and nefor.semantic_type
    if dynamic_item ~= nil then
      local protocol = payload.dynamic
      local sequence = payload.collection_seq
      if type(protocol) ~= "table" or type(protocol.collection) ~= "string"
          or math.type(sequence) ~= "integer" or sequence < 1
          or (protocol.kind ~= "item" and protocol.kind ~= "complete") then
        return nil, string.format(
          "actor '%s' emitted an invalid DynamicList protocol event on '%s'",
          tostring(id), tostring(wire))
      end
      if protocol.kind == "item" then
        if type(protocol.index) ~= "number" or protocol.index < 0
            or protocol.index % 1 ~= 0 or payload.value == nil
            or type(host) ~= "table" or type(host.validate_value) ~= "function" then
          return nil, string.format(
            "actor '%s' emitted an invalid DynamicList item on '%s'",
            tostring(id), tostring(wire))
        end
        local item_value = payload.semantic_value
        if item_value == nil then
          item_value = type(payload.value) == "table" and payload.value.value or payload.value
        end
        local validation_ok, validation = pcall(host.validate_value, dynamic_item, item_value)
        if not validation_ok or type(validation) ~= "table" or validation.ok ~= true then
          return nil, string.format(
            "actor '%s' emitted a malformed DynamicList item on '%s'",
            tostring(id), tostring(wire))
        end
      end
      local streams = self.dynamic_streams[id]
      if streams == nil then
        streams = {}
        self.dynamic_streams[id] = streams
      end
      local route = streams[wire]
      if route == nil then
        route = { cursor = 0 }
        streams[wire] = route
      end
      if sequence <= route.cursor then
        return nil, string.format(
          "actor '%s' emitted after DynamicList completion on '%s'",
          tostring(id), tostring(wire))
      end
      local stream = route.active
      if stream == nil then
        stream = { collection = protocol.collection, sequence = sequence, next_index = 0 }
        route.active = stream
      elseif protocol.collection ~= stream.collection or sequence ~= stream.sequence then
        return nil, string.format(
          "actor '%s' changed DynamicList collection on '%s'",
          tostring(id), tostring(wire))
      end
      if protocol.kind == "item" then
        if protocol.index ~= stream.next_index then
          return nil, string.format(
            "actor '%s' emitted a noncontiguous DynamicList item on '%s'",
            tostring(id), tostring(wire))
        end
        stream.next_index = stream.next_index + 1
      elseif type(protocol.count) ~= "number" or protocol.count < 0
          or protocol.count % 1 ~= 0 or protocol.count ~= stream.next_index then
        return nil, string.format(
          "actor '%s' emitted an invalid DynamicList completion on '%s'",
          tostring(id), tostring(wire))
      else
        route.cursor = sequence
        route.active = nil
      end
    elseif payload.value == nil or type(host) ~= "table"
        or type(host.validate_value) ~= "function" then
      return nil, string.format(
        "actor '%s' emitted no canonical semantic value on '%s'",
        tostring(id), tostring(wire))
    end
    if dynamic_item == nil then
      local validation_ok, validation = pcall(host.validate_value, actual_type, semantic_value)
      if not validation_ok or type(validation) ~= "table" or validation.ok ~= true then
        local detail
        if validation_ok and type(validation) == "table" then
          local violation = (validation.violations or {})[1]
          detail = violation and
            (tostring(violation.path) .. ": " .. tostring(violation.message))
            or ((validation.error or {}).message or "semantic value does not conform")
        else
          detail = "semantic validation failed: " .. tostring(validation)
        end
        return nil, string.format(
          "actor '%s' emitted malformed semantic value on '%s': %s",
          tostring(id), tostring(wire), tostring(detail))
      end
    end
  end
  local routed_payload = payload
  if actor.semantic_strict then
    routed_payload = {
      kind = wire,
      value = routed_value,
    }
    -- Keep provider turns and dynamic delivery metadata outside the value.
    -- Keep those explicit channels while dropping raw result metadata.
    for _, field in ipairs({ "messages", "dynamic" }) do
      if payload[field] ~= nil then routed_payload[field] = payload[field] end
    end
    if payload.semantic_value ~= nil then
      routed_payload.semantic_value = payload.semantic_value
    end
  end
  if routed_payload == payload and (payload.control_metadata ~= nil or payload.collection_seq ~= nil) then
    routed_payload = {}
    for key, value in pairs(payload) do
      if key ~= "control_metadata" and key ~= "collection_seq" then routed_payload[key] = value end
    end
  end
  return {
    from = id,
    edge_id = "factory:" .. tostring(id) .. ":" .. tostring(wire),
    type_id = actual_type_id,
    type = actual_type,
    declared_type_id = endpoint.type_id,
    declared_type = endpoint.type,
    constructor_id = constructor_id,
    protocol_wire = wire,
    product_position = -1,
    payload = routed_payload,
    control_metadata = plain_data.copy(payload.control_metadata),
    collection_seq = payload.collection_seq,
  }
end

-- The sink's terminal completion signal (factories/sink.lua). It carries the
-- final result and whether the sink's own writer persisted it; surface it to the
-- control plane as a `mag.run_complete` lifecycle event. The sink declares no
-- outputs, so there is nothing to route.
function M:on_run_complete(id, message)
  self.settle_result(id, message.result, message.persist_result, message.persisted)
end

function M:output_arrival(fields)
  local arrival_id, ordinal = self:next_arrival_id()
  fields.arrival_id = arrival_id
  local source = typed_value.factory(fields)
  local observed = {}
  for key, value in pairs(source.payload) do observed[key] = value end
  observed.semantic_type = source.type
  observed.semantic_type_id = source.type_id
  observed.constructor_id = source.constructor_id
  observed.arrival_id = source.arrival_id
  return source, observed, ordinal
end

-- The result node has only the terminal consumer; no inventory actor or
-- downstream routes are needed for its output.
function M:synthesize_result(id, wire, descriptor, type_id, constructor_id, payload, observation)
  local arrival, output, ordinal = self:output_arrival({
    from = id,
    edge_id = "kernel:" .. id .. ":" .. wire,
    protocol_wire = wire,
    type = descriptor,
    type_id = type_id,
    constructor_id = constructor_id,
    payload = payload,
    observation = observation,
  })
  local artifact = self.persist_output(id, output, ordinal)
  self:publish_arrival(arrival)
  return artifact, arrival.arrival_id
end

-- Declared and kernel-synthesized outputs share observation and topology routing.
function M:route_output(sender_id, tag, message, fields, reject_deferred)
  local sender = self.inventory.get(sender_id)
  if not sender then return end
  if not fields then
    local port = self.output_port and self.output_port(sender_id, tag)
    if not port then return end
    local descriptor, type_id = port.type, port.type_id
    fields = {
      from = sender_id,
      edge_id = "kernel:" .. tostring(sender_id) .. ":" .. tostring(tag),
      type_id = type_id,
      type = descriptor,
      constructor_id = type_id,
      protocol_wire = tag,
      product_position = -1,
      payload = message,
    }
  end
  local source, observed, ordinal = self:output_arrival(fields)
  local attempted, persisted
  local function persist_occurrence()
    if not attempted then
      attempted = true
      persisted = self.persist_output(sender_id, observed, ordinal)
    end
    return persisted
  end
  local accepted, terminal = self.observe_output(sender_id, tag, observed, source, persist_occurrence)
  if accepted == false then return false end
  local feedback
  if not terminal and not attempted and self.defer_feedback then
    feedback = self.defer_feedback(sender_id, tag, observed, source, ordinal)
  end
  if not feedback then persist_occurrence() end
  if not terminal and type(persisted) == "table" and type(persisted.output_path) == "string" then
    -- Preserve the existing downstream projection of nonterminal paths.
    observed.output_path = persisted.output_path
    source.payload.output_path = persisted.output_path
    -- This locates the whole arrival artifact, not any individual result.
    if source.observation then source.observation.output_path = persisted.output_path end
  end
  self:publish_arrival(source)
  source.reject_deferred = reject_deferred
  source.private_feedback = feedback
  if self.transform_route then self.transform_route(sender_id, tag, source) end
  if feedback and not feedback.claimed then feedback.fallback() end
end

function M:descriptor_for_id(actor_id, type_id)
  local actor = self.inventory.get(actor_id)
  for _, endpoint in ipairs((actor and actor.outputs) or {}) do
    if endpoint.type_id == type_id then return endpoint.type end
  end
  local input = actor and actor.input
  if input and input.type_id == type_id then return input.type end
  if self.type_declarations[type_id] then return self.type_declarations[type_id] end
  error(string.format("actor '%s' has no descriptor for semantic id '%s'",
    tostring(actor_id), tostring(type_id)))
end

-- Deliver one typed message to a destination id. Dead target → dropped as a
-- logged no-op (docs/ir.md: the sender computed the send while the target
-- lived). Live target → fed to the firing machine, constructed or not: the
-- machine buffers partial product inputs, and an assembled activation
-- constructs the instance on demand (activate).
function M:deliver(dest_id, arrival, legacy_tag, legacy_message)
  if not typed_value.is_trusted(arrival) then
    local from = arrival
    local dest = self.inventory.get(dest_id)
    local input = dest and dest.input
    arrival = typed_value.initial({
      arrival_id = self:next_arrival_id(),
      from = from,
      type_id = (input and input.type_id) or tostring(legacy_tag),
      type = (input and input.type) or
        { kind = "named", name = "legacy." .. tostring(legacy_tag), arguments = {} },
      constructor_id = (input and input.type_id) or tostring(legacy_tag),
      protocol_wire = legacy_tag,
      product_position = -1,
      payload = legacy_message,
    })
  end
  local dest = self.inventory.get(dest_id)
  if not dest or dest.state == "dead" then
    if arrival.reject_deferred then arrival.reject_deferred() end
    if arrival.discard_tool_batch then arrival.discard_tool_batch("feedback_target_dead") end
    self.log.info(string.format("send dropped: target '%s' is dead", tostring(dest_id)))
    return
  end
  self:publish_arrival(arrival)
  self:fire(dest_id, arrival)
end

function M:deliver_initial(dest_id, from, message)
  local dest = self.inventory.get(dest_id)
  if not dest or type(dest.input) ~= "table" then
    local content = message.content or {}
    return self:deliver(dest_id, from, content.kind, content)
  end
  local type_id = message.semantic_type_id or dest.input.type_id or
    ((message.content or {}).kind)
  local descriptor = message.semantic_type or dest.input.type or
    { kind = "named", name = "legacy." .. tostring(type_id), arguments = {} }
  local content = message.content
  local host = nefor and nefor.semantic_type
  if dest.input.type_id and (type(host) ~= "table"
      or type(host.accepts) ~= "function"
      or not host.accepts(dest.input.type, descriptor)) then
    local detail = string.format(
      "initial message for '%s' has incompatible semantic type id '%s', expected '%s'",
      tostring(dest_id), tostring(type_id), tostring(dest.input.type_id))
    self.events(graph_protocol.run_failed { from = dest_id, failure = "typed-input", error = detail })
    return
  end
  local constructor_id = nil
  if type(descriptor) == "table" and descriptor.kind == "adt"
      and type(content) == "table" and type(content.value) == "table"
      and type(content.value.constructor) == "string"
      and type(host) == "table" and type(host.constructor) == "function" then
    local ok, constructor = pcall(host.constructor, descriptor, content.value.constructor)
    if ok and type(constructor) == "table" then constructor_id = constructor.id end
  end
  self:deliver(dest_id, typed_value.initial({
    arrival_id = self:next_arrival_id(),
    from = from,
    type_id = type_id,
    type = descriptor,
    declared_type_id = dest.input.type_id,
    declared_type = dest.input.type,
    constructor_id = constructor_id,
    protocol_wire = (content and content.kind) or dest.input.wire,
    product_position = -1,
    payload = content,
  }))
end

-- Feed one arrival to the destination's firing machine (the port whose input
-- contract accepts the tag) and dispatch every activation it assembles.
--
-- No port accepting the tag is a WIRING BUG, not a race: apply-time
-- validation catches every statically-visible mismatch (inventory.lua,
-- validate_routes), so anything reaching this branch is a dynamic mismatch
-- (a modification message with an unaccepted kind, a contract drifting
-- mid-run). It used to warn-drop — which starved the destination forever and
-- hung the run with zero pending work (the shipped exhaust bug) — so it now
-- escalates to the control plane as mag.run_failed and the host fails the
-- run. Sends to DEAD targets stay drop-and-log (deliver above — settled race
-- semantics, untouched).
function M:fire(dest_id, arrival, legacy_tag, legacy_message)
  if not typed_value.is_trusted(arrival) then
    local from = arrival
    local dest = self.inventory.get(dest_id)
    local input = dest and dest.input
    arrival = typed_value.initial({
      arrival_id = self:next_arrival_id(),
      from = from,
      type_id = (input and input.type_id) or tostring(legacy_tag),
      type = (input and input.type) or
        { kind = "named", name = "legacy." .. tostring(legacy_tag), arguments = {} },
      constructor_id = (input and input.type_id) or tostring(legacy_tag),
      protocol_wire = legacy_tag,
      product_position = -1,
      payload = legacy_message,
    })
  end
  self:publish_arrival(arrival)
  local ports = self:machines_for(dest_id, arrival)
  for port, machine in pairs(ports) do
    if machine:accepts(arrival.protocol_wire) then
      for _, activation in ipairs(machine:offer(
        arrival.from, arrival.protocol_wire, arrival)) do
        local values = {}
        for index, message in ipairs(activation.messages or {}) do
          values[index] = message.message
        end
        activation.observed_port = port
        activation.observed_value = #values == 1 and values[1] or values
        self:activate(dest_id, activation)
      end
      return
    end
  end
  local detail = string.format(
    "actor '%s' has no input port accepting tag '%s' (sent from '%s'); failing the run",
    tostring(dest_id), tostring(arrival.protocol_wire), tostring(arrival.from))
  self.log.error(detail)
  self.events(graph_protocol.run_failed {
    from = dest_id,
    failure = "no-input-port",
    error = detail,
  })
end

-- Topology supplies complete typed inputs, including destination-owned product
-- assembly. Firing owns activation, not a second set of route-derived joins.
function M:machines_for(id, _arrival)
  local existing = self.machines[id]
  if existing then
    return existing
  end
  local actor = self.inventory.get(id)
  local decl = actor and self.registry:declaration(actor.factory)
  local ports = {}
  if decl and type(decl.inputs) == "table" then
    for port, in_shape in pairs(decl.inputs) do
      local semantic = actor.input and actor.input.type_id and
        {
          input_type_id = actor.input.type_id,
          kind = actor.input.type and actor.input.type.kind == "product"
            and "product" or "single",
        } or nil
      ports[port] = firing.build(in_shape, nil, semantic)
    end
  end
  self.machines[id] = ports
  return ports
end

function M:activate(id, activation)
  local queue = self.activation_queues[id]
  if not queue then
    local actor = self.inventory.get(id)
    if not actor or not self.registry:queues_while_busy(actor.factory) then
      return self:deliver_activation(id, activation)
    end
    queue = { head = 1, tail = 0, items = {}, phase = "ready" }
    self.activation_queues[id] = queue
  end
  queue.tail = queue.tail + 1
  queue.items[queue.tail] = activation
  self:advance_activations(id, queue)
end

function M:advance_activations(id, queue)
  if queue.pumping or queue.phase ~= "ready" then return end
  -- A synchronous completion may make the next input ready before deliver
  -- returns. Let this loop start it rather than growing the Lua stack.
  queue.pumping = true
  while self.activation_queues[id] == queue and queue.phase == "ready" do
    if queue.head > queue.tail then
      self.activation_queues[id] = nil
      break
    end
    local activation = queue.items[queue.head]
    queue.items[queue.head] = nil
    queue.head = queue.head + 1
    queue.phase = "running"
    if not self:deliver_activation(id, activation) then
      self.activation_queues[id] = nil
      break
    end
  end
  queue.pumping = nil
end

-- Hand one assembled activation to the instance — constructing it first when
-- this is the actor's first activation — and apply its completion. The
-- instance emits its declared outputs synchronously through its emitter (so
-- they are already routed by the time deliver returns); the kernel then emits
-- the reserved status type for the completion (docs/ir.md, Firing).
function M:deliver_activation(id, activation)
  local instance = self.instances[id] or self:construct_instance(id)
  if not instance or type(instance.deliver) ~= "function" then
    self.log.warn(string.format("actor '%s' has no deliver entry point", tostring(id)))
    return
  end
  self:publish_firing(id, activation)
  self:mark_busy(id)
  local completion = instance.deliver(activation)
  self:apply_completion(id, completion)
  return true
end

-- Open the actor's busy window (mag.actor_busy — see the activity-event
-- comment at the top). Activation delivery and actor-reported activity reuse
-- the open window, keeping busy/idle alternation strict per actor.
function M:mark_busy(id)
  if self.busy[id] then
    return
  end
  self.busy[id] = self.now_ms()
  self.events(graph_protocol.actor_busy { id = id })
end

-- Settle the actor's busy window (mag.actor_idle, carrying the window's
-- busy_ms). A settle with no open window — e.g. a port-bypass delivery that
-- never went through activate — is a no-op, keeping the alternation strict.
function M:mark_idle(id)
  local since = self.busy[id]
  if since == nil then
    return
  end
  self.busy[id] = nil
  self.events(graph_protocol.actor_idle { id = id, busy_ms = self.now_ms() - since })
end

-- Construct the instance for a registered spec via the injected hook — the
-- lazy-construction point, reached exactly at the actor's first satisfied
-- input contract. The factory confirms with its `mag.ready` emit DURING the
-- hook (on_emit → on_ready → the `mag.actor_ready` event), so ready precedes
-- the first delivery. A construct failure must not strand the run — with no
-- readiness deadline, nothing else would ever surface it — so it escalates to
-- the control plane as `mag.run_failed` and the host fails the run.
function M:construct_instance(id)
  if not self.construct then
    return nil
  end
  local record = self.inventory.get(id)
  if not record or record.state ~= "alive" then
    return nil
  end
  local instance, err = self.construct(record)
  if err or not instance then
    local detail = string.format("construct failed for '%s' (factory '%s'): %s",
      tostring(id), tostring(record.factory), tostring(err))
    self.log.error(detail)
    self.events(graph_protocol.run_failed { from = id, failure = "construct", error = detail })
    return nil
  end
  self:bind(id, instance)
  return instance
end

-- Emit the kernel-synthesized status type for a completion. Successful
-- completion emits mag.Unit along the actor's mag.Unit routes (dependency
-- edges); mag.Unit with no matching route entry is a silent no-op — an actor
-- with no dependents simply notifies no one. A suffered failure emits the
-- failure-typed output where the sender routes that tag (composed failure
-- handling); an UNROUTED failure must not vanish the same way — nothing else
-- would ever fire, the sink never completes, and the host waits forever on a
-- run that silently died. Escalate it to the control plane as a run failure
-- (mag.run_failed) carrying the failure detail. `nil`/"pending" defers (async
-- capability path).
function M:apply_completion(id, completion)
  if completion == nil then
    return
  end
  if completion == "ok" then
    completion = { status = "ok" }
  end
  local queue = self.activation_queues[id]
  -- Keep the queue locked through status routing: a status edge can feed a
  -- new input back to this actor, behind the inputs already waiting.
  -- Any real settle — ok or failed, routed or escalated — closes the busy
  -- window BEFORE the status type routes downstream, so the wire reads
  -- idle(this actor) → busy(dependent) in delivery order.
  if completion.status == "idle" then
    -- A synchronous control input acknowledged without completing a turn.
    self:mark_idle(id)
  elseif completion.status == "ok" then
    self:mark_idle(id)
    self:route_output(id, UNIT, { kind = UNIT, from = id })
  elseif completion.status == "failed" and completion.failure then
    self:mark_idle(id)
    local routed = self.output_port and self.output_port(id, completion.failure)
    if routed then
      self:route_output(id, completion.failure, { kind = completion.failure, from = id, value = completion.value })
    else
      local value = completion.value
      local detail
      if type(value) == "table" and type(value.error) == "string" and #value.error > 0 then
        detail = value.error
      else
        detail = string.format("actor '%s' failed with %s", tostring(id), tostring(completion.failure))
      end
      self.events(graph_protocol.run_failed {
        from = id,
        failure = completion.failure,
        error = detail,
        value = value,
      })
      return
    end
  else
    return
  end
  if queue and self.activation_queues[id] == queue then
    queue.phase = "ready"
    self:advance_activations(id, queue)
  end
end

-- An actor's request to a capability plugin. Mint a tracked request id, record
-- the requester (+ its opaque ref), and put a tool.invoke-shaped envelope on
-- the injected bus — request/response correlation as one kernel concern
-- (correlation.lua). `from` stamps the
-- emitting actor's plain address onto the outbound envelope (observability:
-- consumers see WHICH actor is invoking without parsing the scoped
-- correlation id; the run is already identifiable via that id / the run
-- context).
function M:on_capability_invoke(id, message)
  local request_id = self.correlation:open(id, message.ref)
  local tracked = self.correlation:peek(request_id)
  tracked.cancel_group = message.cancel_group
  local actor = self.inventory.get(id)
  if actor and (actor.factory == "nefor.factory.run-tool" or actor.factory == "run-tool")
      and message.capability == "write_file" and message.tool_slot then
    tracked.prepared_write_slot = true
  end
  local invocation = nil
  if type(self.invocation_provenance) == "function" then
    invocation = self.invocation_provenance(id, request_id, message)
    -- Use the emitting instance's installed declaration, not a policy or
    -- actor name carried in the message or its tool arguments.
    if invocation and actor and (actor.factory == "nefor.factory.run-tool" or actor.factory == "run-tool") and actor.params then
      invocation.creator_policy = approval.from_mag(actor.params.tool_approval_policy)
    end
  end
  -- Bind the image occurrence to the provider call before any reply or fact append.
  if invocation and message.capability == "read_image" and type(tracked.ref) == "table"
      and type(tracked.ref.call_id) == "string" and tracked.ref.call_id ~= "" then
    invocation.tool_call_id = tracked.ref.call_id
    tracked.image_binding = { capability_id = request_id, tool_call_id = tracked.ref.call_id }
  end
  if invocation and message.deferred_output then
    local record = self.inventory.get(id)
    for _, endpoint in ipairs(record.outputs) do
      if endpoint.wire == message.deferred_output then
        local entry = self.correlation:peek(request_id)
        entry.deferred_output = endpoint
        entry.deferred_metadata = plain_data.copy(message.control_metadata)
        invocation.deferred_reply = true
        break
      end
    end
    assert(invocation.deferred_reply, "deferred reply requires a declared output")
  end
  if invocation and message.tool_slot then
    invocation.tool_slot = plain_data.copy(message.tool_slot)
  end
  self.bus_emit(tool_protocol.invoke {
    class = message.class,
    id = request_id,
    from = id,
    name = message.capability,
    args = message.request,
    invocation = invocation,
  })
end

-- The host calls this when a correlated bus response (tool.result-shaped:
-- { id, result | error }) arrives. The reply routes back to the requesting
-- actor as a reply activation. Returns true when the correlation was OURS
-- (open in this router) — even when the reply then drops on a dead requester
-- — so a multi-run host can dispatch a response across run contexts and stop
-- at the owner. An unknown id is not ours: returns false, ignored.
function M:bus_observation(response)
  response = response or {}
  local entry = self.correlation:peek(response.id)
  if not entry then return false end
  local instance = self.instances[entry.requester]
  if instance and type(instance.handle_observation) == "function" then
    instance.handle_observation(response)
  end
  return true
end

-- Trusted host call only. Do not deliver a reply, settle the firing, or
-- run queued graph operations. The returned event is the ordinary MAG
-- diagnostic, not a new stream or a conversation continuation fact.
function M:record_prepared_write(id, output)
  local entry = self.correlation:peek(id)
  if not entry or not entry.prepared_write_slot or entry.deferred_output then return nil end
  local dest = self.inventory.get(entry.requester)
  local instance = self.instances[entry.requester]
  if not dest or dest.state ~= "alive" or not instance or not instance.record_prepared_write then return nil end
  self.correlation:close(id)
  return instance.record_prepared_write(entry.ref, output)
end

function M:bus_response(response)

  response = response or {}
  local entry = self.correlation:close(response.id)
  if not entry then
    return false
  end
  local dest = self.inventory.get(entry.requester)
  if not dest or dest.state == "dead" then
    if entry.early_reply then self:deferred_receipt(entry.early_reply, false) end
    self.log.info(string.format("capability reply dropped: requester '%s' is dead", tostring(entry.requester)))
    return true
  end
  local instance = self.instances[entry.requester]
  if not instance or type(instance.deliver) ~= "function" then
    return true
  end
  if self.record_image_binding and entry.image_binding and not response.error
      and model_context.is_image_reference(response.result) then
    self.record_image_binding(response.result.occurrence, entry.image_binding)
  end
  local completion, slot_accepted = instance.deliver({
    kind = "reply",
    ref = entry.ref,
    result = response.result,
    output_path = response.output_path,
    full_tool_output_path = response.full_tool_output_path,
    error = response.error,
    completion_delivery = response.completion_delivery,
    synthetic_interrupt = response.synthetic_interrupt,
  })
  self:apply_completion(entry.requester, completion)
  if entry.deferred_output and response.completion_delivery == "async" and not response.error then
    self.deferred_replies[response.id] = entry
    if entry.early_reply then self:bus_deferred_reply(entry.early_reply) end
  elseif entry.early_reply then
    self:deferred_receipt(entry.early_reply, false)
  end
  return true, entry.prepared_write_slot and not entry.deferred_output and slot_accepted == true
end

-- A deferred reply is a separate occurrence, never a second firing settlement.
-- Its output and descriptor were chosen when the original invocation left.
function M:deferred_receipt(reply, accepted)
  if reply.disposition == "deliver" then
    self.bus_emit(graph_protocol.deferred_reply_received { id = reply.id, accepted = accepted })
  end
end

function M:bus_deferred_reply(reply)
  local entry = self.deferred_replies[reply.id]
  if not entry then
    -- The normal reply travels through the gate, so the terminal notice can
    -- overtake it. Nothing is released until the gate returns an async ack.
    local pending = self.correlation:peek(reply.id)
    if not pending or not pending.deferred_output then return false end
    if not pending.early_reply then pending.early_reply = reply end
    return true
  end
  self.deferred_replies[reply.id] = nil
  if reply.disposition == "discard" then return true end
  local dest = self.inventory.get(entry.requester)
  local endpoint = entry.deferred_output
  local accepted = dest ~= nil and dest.state == "alive" and reply.disposition == "deliver"
    and nefor.semantic_type.validate_value(endpoint.type, reply.value).ok == true
  if accepted then
    -- The routed inbox can reject an occurrence even while its actor is alive.
    self:on_emit(entry.requester, {kind=endpoint.wire, from=entry.requester, value=reply.value,
      control_metadata=entry.deferred_metadata}, nil, nil, nil, function() accepted = false end)
  end
  self:deferred_receipt(reply, accepted)
  return true
end

-- Cancellation is requested by an actor, never inferred from an input.
-- An opaque group links a tool batch to just the correlations it opened.
function M:cancel_capabilities(id, message)
  if message.ref then
    local request_id = self.correlation:request_id(id, message.ref)
        if request_id then
      self.bus_emit(tool_protocol.cancel { id = request_id })
      self:bus_response({ id = request_id, error = message.reason, synthetic_interrupt = true })
    end
    return
  end
  if not message.group then return end
  local ids = {}
  for _, request_id in ipairs(self.correlation:pending_ids()) do
    if self.correlation:peek(request_id).cancel_group == message.group then
      ids[#ids + 1] = request_id
    end
  end
  for _, request_id in ipairs(ids) do self.bus_emit(tool_protocol.cancel { id = request_id }) end
  for _, request_id in ipairs(ids) do
    self:bus_response({ id = request_id, error = message.reason, synthetic_interrupt = true })
  end
end

-- GRACEFUL interrupt of this run's in-flight work (NOT a kill). For every OPEN
-- capability correlation in this run:
--   1. emit a `tool.cancel` per correlation. Real termination first.
--   2. settle the correlation by delivering a synthesized FAILED reply
--      ("interrupted by user") through the EXISTING reply path (bus_response —
--      close + reply activation). The failure lands on the emitting actor's
--      pending completion in THIS run. The receiving actor decides how to
--      settle its own work; an authored model records interrupted feedback
--      without opening another provider round. The run context stays alive.
-- Ids are snapshotted before settling so work opened by a reply handler is
-- not part of this interrupt. Returns the number of correlations settled.
function M:interrupt(failure)
  self.deferred_replies = {}
  failure = failure or "interrupted by user"
  local ids = self.correlation:pending_ids()
  -- Phase 1: real termination requests for every open correlation.
  for _, request_id in ipairs(ids) do
    self.bus_emit(tool_protocol.cancel { id = request_id })
  end
  -- Phase 2: synthetic failed settle, reusing the reply-delivery path.
  local settled = 0
  for _, request_id in ipairs(ids) do
    if self:bus_response({ id = request_id, error = failure, synthetic_interrupt = true }) then
      settled = settled + 1
    end
  end
  return settled
end

-- The factory confirmed the id is ready (actor-model.md, Lifecycle). With
-- lazy construction this fires inside construct_instance, at the actor's
-- first activation — ready now MEANS "began work". Surface it as a lifecycle
-- event ahead of the first delivery.
function M:on_ready(id)
  if self.ready[id] then
    return
  end
  self.ready[id] = true
  self.events(graph_protocol.actor_ready { id = id })
end

-- Read-only readiness probe: has this id constructed and confirmed? True only
-- for actors that began work (fired at least once).
function M:is_ready(id)
  return self.ready[id] == true
end

-- Cancel every open capability owned by a dying actor, then let its instance
-- clear local state. Correlation owns generated request ids; factories retain
-- only opaque refs and never emit provider/tool cancellation wires.
function M:dispatch_kill(id)
  local requests = self.correlation:take_requester(id)
  for _, request in ipairs(requests) do
    self.bus_emit(tool_protocol.cancel { id = request.id })
    if request.entry.early_reply then self:deferred_receipt(request.entry.early_reply, false) end
  end

  local instance = self.instances[id]
  if not instance or type(instance.handle_kill) ~= "function" then
    return #requests > 0
  end
  self.signaling[id] = "kill"
  instance.handle_kill()
  self.signaling[id] = nil
  return true
end

-- Graceful drain calls the instance's local handler where declared. Reserved
-- completion signals keep their control-plane paths;
-- non-reserved signal traffic reaches the bus directly.
function M:drain(id)
  local instance = self.instances[id]
  if not instance or type(instance.handle_drain) ~= "function" then
    return false
  end
  self.signaling[id] = "drain"
  instance.handle_drain()
  self.signaling[id] = nil
  return true
end

-- Queue a user message at an LLM actor's transcript boundary. The factory
-- owns when it is safe to append it: after the current provider exchange and
-- any tool results, immediately before the next provider request.
function M:steer(id, message)
  local instance = self.instances[id]
  if not instance or type(instance.handle_steer) ~= "function" then
    return false
  end
  return instance.handle_steer(message) == true
end

-- Drop all local routing state for a killed id. Capability ownership is
-- consumed and cancelled by dispatch_kill before this removal step.
function M:forget(id)
  for request_id, entry in pairs(self.deferred_replies) do
    if entry.requester == id then self.deferred_replies[request_id] = nil end
  end
  self.activation_queues[id] = nil
  self.machines[id] = nil
  self.dynamic_streams[id] = nil
  self.ready[id] = nil
  self.busy[id] = nil
  self.instances[id] = nil
  self.signaling[id] = nil
end

return M
