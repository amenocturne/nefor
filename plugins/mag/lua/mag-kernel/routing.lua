-- plugins/mag/lua/mag-kernel/routing.lua — everything between a node's output
-- and its destination.
--
-- Nodes never see the bus or each other: this module is the delivery layer of
-- one run. It composes the inventory (lifecycle), the firing machines
-- (firing.lua, input contracts) and topology (routes and transforms) into the
-- id-signed value flow:
--
--   * Firing by input contract. A delivered value feeds the destination's
--     firing machine; one assembled activation per complete input.
--   * Lazy opening. A node's instance is opened in its work host at the
--     node's FIRST assembled activation (`mag.actor_ready`, "began work"); an
--     actor whose contract is never satisfied never opens.
--   * Kernel-emitted status types. When a node reports success the runtime
--     emits `mag.Unit` along that node's `mag.Unit` routes; on a failure, the
--     failure-typed output, or a run failure when nothing routes it.
--
-- What a node does happens in its work host (work.lua). Routing hands the host
-- one activation per firing (`fire`) and gets back `done` messages carrying
-- the node's outputs, in order, and the status it reported (`on_done`).
--
-- Values may carry opaque tokens from the work host (a discardable tool batch,
-- a rejectable deferred reply, a feedback hand-off). Routing never interprets
-- them; it reports a dropped value through `dropped(token, reason)` and a
-- routed feedback hand-off through `arrival_routed(token)`.

local firing = require("firing")
local kinds = require("kinds")
local graph_protocol = require("nefor.graph_protocol")
local typed_value = require("typed-value")
local plain_data = require("plain-data")

local M = {}
M.__index = M

local UNIT = kinds.Unit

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
    -- The work host that runs a node: fn(record) -> host (work.lua).
    host_for = opts.host_for,
    -- Injected lifecycle-event sink (observer.lua's EVENTS set) and per-node
    -- output persistence sink. Both default to no-ops so routing stays pure and
    -- unit-testable; init.lua wires the real emitter and an output-persistence-
    -- backed writer, tests pass capturing stubs.
    events = opts.events or noop,
    persist_output = opts.persist_output or noop,
    defer_feedback = opts.defer_feedback,
    arrival_routed = opts.arrival_routed or noop,
    dropped = opts.dropped or noop,
    observe_output = opts.observe_output or noop,
    transform_route = opts.transform_route,
    output_port = opts.output_port,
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
    machines = {}, -- id -> { port -> firing machine }
    ready = {}, -- id -> true once the node's instance opened
    busy = {}, -- id -> busy-since stamp while the node has an open firing
    open_firings = {}, -- id -> set of firing ids the node has not answered
    dynamic_streams = {}, -- actor -> wire -> ordered DynamicList protocol state
    published_arrivals = {}, -- arrival id -> true once its payload became a bus fact
    type_declarations = {}, -- stable id -> immutable artifact descriptor
    arrival_seq = 0,
    firing_seq = 0,
  }, M)
  return self
end

function M:set_host_for(fn)
  self.host_for = fn
end

function M:register_type_declarations(declarations)
  for id, descriptor in pairs(declarations or {}) do
    self.type_declarations[id] = descriptor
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

-- A node's `done`: route its outputs in order; a done with a status closes
-- the firing it names and applies the status. A done from a node the runtime
-- no longer routes is ignored, each part reported.
function M:on_done(id, done)
  local actor = self.inventory.get(id)
  if not actor or actor.state ~= "alive" then
    for _, output in ipairs(done.outputs or {}) do
      self.events(graph_protocol.emission_ignored {
        from = id, message_kind = output.message and output.message.kind, reason = "actor_dead",
      })
      self:drop_tokens(output, "feedback_target_dead")
    end
    return false
  end
  for _, output in ipairs(done.outputs or {}) do
    local message = output.message or {}
    local kind = message.kind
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
    fields.observation = output.observation
    fields.discard_tool_batch = output.discard_tool_batch
    self:route_output(id, kind, message, fields, output.reject_deferred)
  end
  if done.firing_id ~= nil and done.status ~= nil then self:close_firing(id, done.firing_id) end
  if done.status ~= nil then
    self:apply_completion(id, { status = done.status, failure = done.failure, value = done.value })
  end
end

function M:drop_tokens(arrival, reason)
  if arrival.reject_deferred then self.dropped(arrival.reject_deferred) end
  if arrival.discard_tool_batch then self.dropped(arrival.discard_tool_batch, reason) end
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
  if feedback then self.arrival_routed(feedback) end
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
function M:deliver(dest_id, arrival)
  assert(typed_value.is_trusted(arrival), "deliver needs a typed arrival")
  local dest = self.inventory.get(dest_id)
  if not dest or dest.state == "dead" then
    self:drop_tokens(arrival, "feedback_target_dead")
    self.log.info(string.format("send dropped: target '%s' is dead", tostring(dest_id)))
    return
  end
  self:publish_arrival(arrival)
  self:fire(dest_id, arrival)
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
function M:fire(dest_id, arrival)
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
  return self:deliver_activation(id, activation)
end

-- Hand one assembled activation to the node's work host — opening the node
-- first when this is its first activation. The host answers with `done`
-- messages (on_done), synchronously or later.
function M:deliver_activation(id, activation)
  local record = self.inventory.get(id)
  if not record or record.state ~= "alive" then return end
  local host = self.host_for(record)
  if not self.ready[id] then
    local opened, err = host:open(record)
    if not opened then
      local detail = string.format("construct failed for '%s' (factory '%s'): %s",
        tostring(id), tostring(record.factory), tostring(err))
      self.log.error(detail)
      self.events(graph_protocol.run_failed { from = id, failure = "construct", error = detail })
      return
    end
    self.ready[id] = true
    self.events(graph_protocol.actor_ready { id = id })
  end
  self:publish_firing(id, activation)
  self:open_firing(id, activation.firing_id)
  host:fire(id, activation)
  return true
end

-- A node is busy while it has a firing it has not answered. The first open
-- firing opens the busy window (mag.actor_busy); answering the last one
-- closes it (mag.actor_idle, carrying the window's busy_ms).
function M:open_firing(id, firing_id)
  local open = self.open_firings[id]
  if open == nil then
    open = {}
    self.open_firings[id] = open
  end
  open[firing_id] = true
  self:mark_busy(id)
end

function M:close_firing(id, firing_id)
  local open = self.open_firings[id]
  if not open or not open[firing_id] then return end
  open[firing_id] = nil
  if next(open) == nil then
    self.open_firings[id] = nil
    self:mark_idle(id)
  end
end

function M:mark_busy(id)
  if self.busy[id] then
    return
  end
  self.busy[id] = self.now_ms()
  self.events(graph_protocol.actor_busy { id = id })
end

function M:mark_idle(id)
  local since = self.busy[id]
  if since == nil then
    return
  end
  self.busy[id] = nil
  self.events(graph_protocol.actor_idle { id = id, busy_ms = self.now_ms() - since })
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
  -- The answered firing already closed its busy window (on_done), so the wire
  -- reads idle(this actor) → busy(dependent) in delivery order.
  if completion.status == "ok" then
    self:route_output(id, UNIT, { kind = UNIT, from = id })
  elseif completion.status == "failed" and completion.failure then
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
  end
end

-- Read-only readiness probe: has this id opened? True only for actors that
-- began work (fired at least once).
function M:is_ready(id)
  return self.ready[id] == true
end

-- The node left the graph: its work host settles and forgets it, then routing
-- drops its firing state.
function M:kill(id)
  local record = self.inventory.get(id)
  if record and self.ready[id] then self.host_for(record):kill(id) end
  self:forget(id)
end

-- Drop all local routing state for a killed id.
function M:forget(id)
  self.machines[id] = nil
  self.dynamic_streams[id] = nil
  self.ready[id] = nil
  self.busy[id] = nil
  self.open_firings[id] = nil
end

return M
