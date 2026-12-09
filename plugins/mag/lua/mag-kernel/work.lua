-- The work host: where node work runs while the node types still live in the
-- plugin.
--
-- The graph runtime decides which node fires with which input; it never runs
-- node logic. It talks to the work host only through plain data:
--
--   runtime → host   open(record)            construct the node instance
--                    fire(id, activation)    one complete input
--                    kill(id)                the node left the graph
--                    interrupt(reason)       settle the run's open work
--                    signal(id, name, msg)   e.g. steer
--   host → runtime   done(id, done)          outputs and a status
--
-- A `done` carries the outputs a node produced and, when they answer a
-- firing, that firing's id and its status: "ok" or "failed". Returning the
-- output is what ends a firing. Outputs are routed by the runtime after the
-- call into the node returns.

-- Values that travel through the graph sometimes carry a way back to the node
-- that produced them (a tool batch that is discarded, a deferred reply that is
-- rejected, feedback someone claims). The runtime carries those as opaque
-- tokens; the host turns them back into callbacks when it hands an input to a
-- node, and runs them when the runtime reports the value was dropped.
--
-- Capability requests (`capability.invoke`) are the host's: it mints the
-- request id, puts `tool.invoke` on the bus, and hands the correlated reply
-- back to the node that asked.

local correlation = require("correlation")
local kinds = require("kinds")
local tool_protocol = require("nefor.tool_protocol")
local approval = require("nefor.tool_approval")
local graph_protocol = require("nefor.graph_protocol")
local plain_data = require("plain-data")
local model_context = require("libs.model-context")

local M = {}
M.__index = M

local READY = kinds.ready
local CAP_INVOKE = "capability.invoke"
local BUSY = kinds.busy
local COMPLETE = kinds.complete
local FAILED = kinds.failed

local function noop() end

local function shallow_copy(value)
  local copy = {}
  for key, item in pairs(value) do copy[key] = item end
  return copy
end

local TOKEN_FIELDS = { "discard_tool_batch", "reject_deferred", "private_feedback" }

-- opts:
--   construct(record, emit) -> instance | nil, err
--   done(id, done)          runtime entry for a node's outputs and status
--   bus(envelope)           put an envelope on the bus, stamped with the run
--   observe(event)          publish a run-stamped observation event
--   live(id) -> bool        whether the runtime still routes to the node
--   invocation_provenance(id, request_id, request) -> table | nil
--   gen_id() -> string      a run-scoped capability request id
--   log                     { info, warn, error }
function M.new(opts)
  local log = opts.log or {}
  return setmetatable({
    construct_instance = assert(opts.construct, "work host needs construct"),
    runtime_done = assert(opts.done, "work host needs done"),
    bus_emit = opts.bus or noop,
    observe = opts.observe or noop,
    live = opts.live or function() return true end,
    invocation_provenance = opts.invocation_provenance,
    log = { info = log.info or noop, warn = log.warn or noop, error = log.error or noop },
    correlation = correlation.new(opts.gen_id),
    instances = {},
    records = {},
    generations = {},
    killing = {},
    frames = {},
    open_firings = {},
    deferred_replies = {},
    image_bindings = {},
    tokens = {},
    token_seq = 0,
  }, M)
end

-- ---- tokens ----------------------------------------------------------------

-- A callback becomes a string token. A feedback hand-off becomes
-- `{ id, destination }`: routing gives it only to the node it names.
function M:token(target)
  if target == nil or type(target) == "string" then return target end
  self.token_seq = self.token_seq + 1
  local id = "token:" .. tostring(self.token_seq)
  self.tokens[id] = target
  if type(target) == "table" then return { id = id, destination = target.destination } end
  return id
end

local function token_target(self, token)
  local id = type(token) == "table" and token.id or token
  return id ~= nil and self.tokens[id] or nil
end

-- The runtime reports that a value carrying `token` was dropped.
function M:dropped(token, ...)
  local callback = token_target(self, token)
  if type(callback) == "function" then callback(...) end
end

-- The runtime reports a feedback hand-off whose value was routed; one nobody
-- claimed falls back to eager persistence.
function M:arrival_routed(token)
  local handoff = token_target(self, token)
  if type(handoff) == "table" and not handoff.claimed then handoff.fallback() end
end

local function bind_tokens(self, arrival)
  if type(arrival) ~= "table" then return arrival end
  local bound
  for _, field in ipairs(TOKEN_FIELDS) do
    local target = token_target(self, arrival[field])
    if target ~= nil then
      bound = bound or shallow_copy(arrival)
      if type(target) == "function" then
        bound[field] = function(...) return target(...) end
      else
        bound[field] = target
      end
    end
  end
  return bound or arrival
end

-- ---- emission --------------------------------------------------------------

-- A firing ends when the node answers it: with its output, with a status it
-- reports (success or failure), or by returning from the input without
-- waiting for anything. Nodes whose work outlives the call (a provider
-- request, a tool batch) answer later; their answer closes their oldest open
-- firing.
local function take_open(self, id, firing_id)
  local open = self.open_firings[id]
  if not open or #open == 0 then return nil end
  if firing_id == nil then return table.remove(open, 1) end
  for index, candidate in ipairs(open) do
    if candidate == firing_id then return table.remove(open, index) end
  end
  return nil
end

local function flush(self, id, segment)
  self.runtime_done(id, segment)
end

-- Run `call` as one call into node `id`. Everything the node emits during
-- the call is collected and handed to the runtime as `done` messages once
-- the call returns. `firing_id` names the firing when the call is a `fire`.
function M:collect(id, firing_id, call)
  local frames = self.frames[id]
  if frames == nil then frames = {}; self.frames[id] = frames end
  local frame = { firing_id = firing_id, segments = {}, current = { outputs = {} } }
  frames[#frames + 1] = frame
  local ok, completion = pcall(call)
  frames[#frames] = nil
  if #frames == 0 then self.frames[id] = nil end
  if not ok then error(completion, 0) end
  local trailing = frame.current
  if firing_id ~= nil then
    local status = nil
    if completion == nil or completion == "ok" then
      status = "ok"
    elseif type(completion) == "table" and completion.status ~= "pending" then
      status = completion.status == "failed" and "failed" or "ok"
    end
    if status ~= nil and take_open(self, id, firing_id) then
      trailing.firing_id, trailing.status = firing_id, status
      if type(completion) == "table" then trailing.failure, trailing.value = completion.failure, completion.value end
    elseif status == "failed" then
      trailing.status, trailing.failure, trailing.value = "failed", completion.failure, completion.value
    end
  else
    -- A reply or observation answers the node's oldest open firing when it
    -- reports a status or produces output.
    local status = nil
    if completion == "ok" then
      status = "ok"
    elseif type(completion) == "table" and completion.status ~= "pending" then
      status = completion.status == "failed" and "failed" or "ok"
    elseif #trailing.outputs > 0 then
      status = "ok"
    end
    if status ~= nil then
      trailing.firing_id = take_open(self, id)
      trailing.status = (trailing.firing_id or status == "failed") and status or nil
      if type(completion) == "table" then trailing.failure, trailing.value = completion.failure, completion.value end
    end
  end
  for _, segment in ipairs(frame.segments) do flush(self, id, segment) end
  if #trailing.outputs > 0 or trailing.status ~= nil then flush(self, id, trailing) end
end

local function top_frame(self, id)
  local frames = self.frames[id]
  return frames and frames[#frames] or nil
end

-- The node reported success or failure for its oldest open firing. A failure
-- with no firing left open still reaches the runtime: it must fail the run.
function M:status(id, status, failure, value)
  local frame = top_frame(self, id)
  local firing_id = take_open(self, id)
  local segment = frame and frame.current or { outputs = {} }
  if firing_id == nil and status ~= "failed" then
    status = nil
  end
  segment.firing_id, segment.status, segment.failure, segment.value = firing_id, status, failure, value
  if frame then
    frame.segments[#frame.segments + 1] = segment
    frame.current = { outputs = {} }
  elseif #segment.outputs > 0 or status ~= nil then
    flush(self, id, segment)
  end
end

function M:output(id, message, observation, discard_tool_batch, reject_deferred)
  local output = {
    message = message,
    observation = observation,
    discard_tool_batch = self:token(discard_tool_batch),
    reject_deferred = self:token(reject_deferred),
  }
  local frame = top_frame(self, id)
  if frame then
    local outputs = frame.current.outputs
    outputs[#outputs + 1] = output
  else
    local firing_id = take_open(self, id)
    flush(self, id, { outputs = { output }, firing_id = firing_id, status = firing_id and "ok" or nil })
  end
end

-- The outbound sink for one node: its entire world for emitting.
function M:emitter(id)
  local generation = (self.generations[id] or 0) + 1
  self.generations[id] = generation
  return function(message, observation, discard_tool_batch)
    self:on_emit(id, message, generation, observation, discard_tool_batch)
  end
end

function M:on_emit(id, message, generation, observation, discard_tool_batch, reject_deferred)
  message = message or {}
  local kind = message.kind
  local current_generation = self.generations[id]
  local stale = generation ~= nil and generation ~= current_generation
  -- A dying node may still put envelopes on the bus from its kill handler,
  -- but its lifecycle acknowledgements and requests no longer count.
  local reserved = kind == READY or kind == CAP_INVOKE or kind == BUSY
    or kind == COMPLETE or kind == FAILED
  local dead = not self.live(id) and not (self.killing[id] and not reserved)
  if stale or (generation ~= nil and dead) then
    self.observe(graph_protocol.emission_ignored {
      from = id,
      message_kind = kind,
      reason = stale and "stale_generation" or "actor_dead",
      generation = generation,
      current_generation = current_generation,
    })
    return false
  end
  if kind == READY or kind == BUSY then
    return
  elseif kind == CAP_INVOKE then
    self:on_capability_invoke(id, message)
  elseif kind == "capability.cancel" then
    self:cancel_capabilities(id, message)
  elseif kind == "mag.idle" or kind == COMPLETE then
    self:status(id, "ok")
  elseif kind == FAILED then
    self:status(id, "failed", message.failure, message.value)
  elseif self.killing[id] then
    -- Final envelopes from the kill handler are capability-bus traffic, not
    -- graph outputs: the runtime no longer routes from a dying node.
    self.bus_emit(message)
  else
    self:output(id, message, observation, discard_tool_batch, reject_deferred)
  end
end

-- ---- runtime entry points --------------------------------------------------

-- Construct the node instance. The runtime calls this at the node's first
-- complete input, before publishing that firing.
function M:open(record)
  if self.instances[record.id] then return true end
  local emit = self:emitter(record.id)
  local instance, err
  self:collect(record.id, nil, function()
    instance, err = self.construct_instance(record, emit)
  end)
  if err or not instance then return nil, err end
  self.instances[record.id] = instance
  self.records[record.id] = record
  return true
end

function M:opened(id)
  return self.instances[id] ~= nil
end

local function factory_activation(self, activation)
  local messages = {}
  for index, message in ipairs(activation.messages or {}) do
    local bound = shallow_copy(message)
    bound.arrival = bind_tokens(self, message.arrival)
    messages[index] = bound
  end
  local copy = shallow_copy(activation)
  copy.messages = messages
  return copy
end

function M:fire(id, activation)
  local instance = self.instances[id]
  if not instance or type(instance.deliver) ~= "function" then
    self.log.warn(string.format("actor '%s' has no deliver entry point", tostring(id)))
    return false
  end
  local open = self.open_firings[id] or {}
  open[#open + 1] = activation.firing_id
  self.open_firings[id] = open
  self:collect(id, activation.firing_id, function()
    return instance.deliver(factory_activation(self, activation))
  end)
  return true
end

-- Queue a user message at an LLM node's transcript boundary. The node owns
-- when it is safe to append it.
function M:signal(id, name, message)
  local instance = self.instances[id]
  if name ~= "steer" or not instance or type(instance.handle_steer) ~= "function" then
    return false
  end
  local accepted = false
  self:collect(id, nil, function() accepted = instance.handle_steer(message) == true end)
  return accepted
end

-- Cancel every open capability owned by a dying node, then let its instance
-- clear local state, then forget it.
function M:kill(id)
  local requests = self.correlation:take_requester(id)
  for _, request in ipairs(requests) do
    self.bus_emit(tool_protocol.cancel { id = request.id })
    if request.entry.early_reply then self:deferred_receipt(request.entry.early_reply, false) end
  end
  local instance = self.instances[id]
  if instance and type(instance.handle_kill) == "function" then
    self.killing[id] = true
    instance.handle_kill()
    self.killing[id] = nil
  end
  for request_id, entry in pairs(self.deferred_replies) do
    if entry.requester == id then self.deferred_replies[request_id] = nil end
  end
  self.instances[id] = nil
  self.records[id] = nil
  self.open_firings[id] = nil
end

-- ---- capabilities ----------------------------------------------------------

function M:on_capability_invoke(id, message)
  local request_id = self.correlation:open(id, message.ref)
  local tracked = self.correlation:peek(request_id)
  tracked.cancel_group = message.cancel_group
  local record = self.records[id] or {}
  local factory = record.factory
  local is_run_tool = factory == "nefor.factory.run-tool" or factory == "run-tool"
  if is_run_tool and message.capability == "write_file" and message.tool_slot then
    tracked.prepared_write_slot = true
  end
  local invocation = nil
  if type(self.invocation_provenance) == "function" then
    invocation = self.invocation_provenance(id, request_id, message)
    -- Use the emitting instance's installed declaration, not a policy or
    -- actor name carried in the message or its tool arguments.
    if invocation and is_run_tool and record.params then
      invocation.creator_policy = approval.from_mag(record.params.tool_approval_policy)
    end
  end
  -- Bind the image occurrence to the provider call before any reply or fact append.
  if invocation and message.capability == "read_image" and type(tracked.ref) == "table"
      and type(tracked.ref.call_id) == "string" and tracked.ref.call_id ~= "" then
    invocation.tool_call_id = tracked.ref.call_id
    tracked.image_binding = { capability_id = request_id, tool_call_id = tracked.ref.call_id }
  end
  if invocation and message.deferred_output then
    for _, endpoint in ipairs(record.outputs or {}) do
      if endpoint.wire == message.deferred_output then
        tracked.deferred_output = endpoint
        tracked.deferred_metadata = plain_data.copy(message.control_metadata)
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

-- A correlated bus observation (a provider stream event) for an open request.
-- Returns true when the request is ours.
function M:bus_observation(response)
  response = response or {}
  local entry = self.correlation:peek(response.id)
  if not entry then return false end
  local instance = self.instances[entry.requester]
  if instance and type(instance.handle_observation) == "function" then
    self:collect(entry.requester, nil, function() instance.handle_observation(response) end)
  end
  return true
end

-- Trusted host call only. Do not deliver a reply or settle the firing. The
-- returned event is the ordinary MAG diagnostic, not yet run-stamped.
function M:record_prepared_write(id, output)
  local entry = self.correlation:peek(id)
  if not entry or not entry.prepared_write_slot or entry.deferred_output then return nil end
  local instance = self.instances[entry.requester]
  if not self.live(entry.requester) or not instance or not instance.record_prepared_write then return nil end
  self.correlation:close(id)
  return instance.record_prepared_write(entry.ref, output)
end

-- A correlated response (tool.result-shaped: { id, result | error }) goes back
-- to the node that asked. Returns true when the request was ours, even when
-- the node has since died.
function M:bus_response(response)
  response = response or {}
  local entry = self.correlation:close(response.id)
  if not entry then
    return false
  end
  if not self.live(entry.requester) then
    if entry.early_reply then self:deferred_receipt(entry.early_reply, false) end
    self.log.info(string.format("capability reply dropped: requester '%s' is dead", tostring(entry.requester)))
    return true
  end
  local instance = self.instances[entry.requester]
  if not instance or type(instance.deliver) ~= "function" then
    return true
  end
  if entry.image_binding and not response.error
      and model_context.is_image_reference(response.result) then
    self.image_bindings[response.result.occurrence] = entry.image_binding
  end
  self:collect(entry.requester, nil, function()
    return instance.deliver({
      kind = "reply",
      ref = entry.ref,
      result = response.result,
      output_path = response.output_path,
      full_tool_output_path = response.full_tool_output_path,
      error = response.error,
      completion_delivery = response.completion_delivery,
      synthetic_interrupt = response.synthetic_interrupt,
    })
  end)
  if entry.deferred_output and response.completion_delivery == "async" and not response.error then
    self.deferred_replies[response.id] = entry
    if entry.early_reply then self:bus_deferred_reply(entry.early_reply) end
  elseif entry.early_reply then
    self:deferred_receipt(entry.early_reply, false)
  end
  return true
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
  local endpoint = entry.deferred_output
  local accepted = self.live(entry.requester) and reply.disposition == "deliver"
    and nefor.semantic_type.validate_value(endpoint.type, reply.value).ok == true
  if accepted then
    -- The routed inbox can reject an occurrence even while its node is alive.
    self:on_emit(entry.requester, {kind=endpoint.wire, from=entry.requester, value=reply.value,
      control_metadata=entry.deferred_metadata}, nil, nil, nil, function() accepted = false end)
  end
  self:deferred_receipt(reply, accepted)
  return true
end

-- Cancellation is requested by a node, never inferred from an input.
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

-- Graceful interrupt of the run's in-flight work (not a kill). Every open
-- capability gets a `tool.cancel`, then a synthesized failed reply through the
-- ordinary reply path; each node decides how to settle its own work. Ids are
-- snapshotted first, so work opened by a reply handler is not interrupted.
-- Returns the number of requests settled.
function M:interrupt(failure)
  self.deferred_replies = {}
  failure = failure or "interrupted by user"
  local ids = self.correlation:pending_ids()
  for _, request_id in ipairs(ids) do
    self.bus_emit(tool_protocol.cancel { id = request_id })
  end
  local settled = 0
  for _, request_id in ipairs(ids) do
    if self:bus_response({ id = request_id, error = failure, synthetic_interrupt = true }) then
      settled = settled + 1
    end
  end
  return settled
end

-- A node's async completion reported by work outside the node (compaction).
function M:complete(id, completion)
  if completion == "ok" then completion = { status = "ok" } end
  if type(completion) ~= "table" or completion.status == "pending" then return end
  if completion.status == "failed" then
    self:status(id, "failed", completion.failure, completion.value)
  else
    self:status(id, "ok")
  end
end

return M
