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
-- A `done` answers one firing: the whole output the node produced for it,
-- the firing's id and its status, "ok" or "failed". Returning the output is
-- what ends a firing. Outputs are routed by the runtime after the call into
-- the node returns.

-- Values that travel through the graph sometimes carry a way back to the node
-- that produced them (a tool batch that is discarded, feedback someone
-- claims). The runtime carries those as opaque integer
-- tokens; the host turns them back into callbacks when it hands an input to a
-- node, and runs them when the runtime reports the value was dropped.
--
-- A node is live from the moment the host starts constructing it until the
-- runtime kills it. A deferred workflow reply that may enter the graph is
-- returned to the runtime as an admission (`take_admissions`); the runtime
-- admits it through the named input node and reports the receipt.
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

local TOKEN_FIELDS = { "discard_tool_batch", "private_feedback" }

-- opts:
--   construct(record, emit) -> instance | nil, err
--   done(id, done)          runtime entry for a node's outputs and status
--   bus(envelope)           put an envelope on the bus, stamped with the run
--   observe(event)          publish a run-stamped observation event
--   live(id) -> bool        whether the runtime still routes to the node;
--                           defaults to the host's own open..kill window
--   invocation_provenance(id, request_id, request) -> table | nil
--   gen_id() -> string      a run-scoped capability request id
--   log                     { info, warn, error }
function M.new(opts)
  local log = opts.log or {}
  local host = setmetatable({
    construct_instance = assert(opts.construct, "work host needs construct"),
    runtime_done = assert(opts.done, "work host needs done"),
    bus_emit = opts.bus or noop,
    observe = opts.observe or noop,
    invocation_provenance = opts.invocation_provenance,
    log = { info = log.info or noop, warn = log.warn or noop, error = log.error or noop },
    correlation = correlation.new(opts.gen_id),
    instances = {},
    records = {},
    generations = {},
    killing = {},
    frames = {},
    deferred_replies = {},
    image_bindings = {},
    tokens = {},
    token_seq = 0,
    alive = {},
    admissions = {},
  }, M)
  host.live = opts.live or function(id) return host.alive[id] == true end
  return host
end

-- ---- tokens ----------------------------------------------------------------

-- A callback becomes an integer token. A feedback hand-off becomes
-- `{ id, destination }`: routing gives it only to the node it names. A token
-- that is already one passes through.
function M:token(target)
  if type(target) ~= "function" and type(target) ~= "table" then return target end
  self.token_seq = self.token_seq + 1
  local id = self.token_seq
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
-- request, a tool batch, a compaction command) answer later, from a call the
-- host attributes to the firing that work started in: a capability reply to
-- the firing that invoked the capability, a compaction continuation to the
-- firing that registered it. The host keeps no ledger of open firings; the
-- runtime's is the only one. Work the host cannot attribute reaches the
-- runtime without a firing: the runtime ignores its outputs, and a failure
-- still fails the run.

-- Run `call` as one call into node `id`, attributed to `firing_id`. `fires`
-- marks the call that delivers that firing's input: returning from it without
-- waiting answers the firing. Everything the node emits during the call is
-- collected; when the call returns, each answer reaches the runtime as one
-- `done` carrying its whole output.
function M:collect(id, firing_id, call, fires)
  local frames = self.frames[id]
  if frames == nil then frames = {}; self.frames[id] = frames end
  local frame = { firing_id = firing_id, dones = {}, outputs = {}, answered = {} }
  frames[#frames + 1] = frame
  local ok, completion = pcall(call)
  frames[#frames] = nil
  if #frames == 0 then self.frames[id] = nil end
  if not ok then error(completion, 0) end
  local status = nil
  if completion == "ok" or (completion == nil and fires) then
    status = "ok"
  elseif type(completion) == "table" and completion.status ~= "pending" then
    status = completion.status == "failed" and "failed" or "ok"
  end
  for _, done in ipairs(frame.dones) do self.runtime_done(id, done) end
  -- Output ends the firing; a bare status the node already reported in this
  -- call adds nothing.
  local answered = firing_id ~= nil and frame.answered[firing_id]
  if #frame.outputs > 0 or (status ~= nil and not answered) then
    local last = { firing_id = firing_id, status = status or "ok", outputs = frame.outputs }
    if status == "failed" and type(completion) == "table" then
      last.failure, last.value = completion.failure, completion.value
    end
    self.runtime_done(id, last)
  end
end

local function top_frame(self, id)
  local frames = self.frames[id]
  return frames and frames[#frames] or nil
end

-- The firing the call in progress into `id` belongs to, if any.
function M:current_firing(id)
  local frame = top_frame(self, id)
  return frame and frame.firing_id or nil
end

-- Run `call` as work of `id` in `firing_id`: work a node queued in one
-- firing and starts from a call that belongs to another.
function M:within(id, firing_id, call)
  if firing_id == nil then return call() end
  local result
  self:collect(id, firing_id, function()
    result = call()
    return { status = "pending" }
  end, false)
  return result
end

-- The node reported success or failure for the firing of the call in
-- progress, which takes the output collected so far.
function M:status(id, status, failure, value)
  local frame = top_frame(self, id)
  local done = { status = status, outputs = frame and frame.outputs or {} }
  if status == "failed" then done.failure, done.value = failure, value end
  if frame then
    done.firing_id = frame.firing_id
    if frame.firing_id ~= nil then frame.answered[frame.firing_id] = true end
    frame.outputs = {}
    frame.dones[#frame.dones + 1] = done
  else
    self.runtime_done(id, done)
  end
end

function M:output(id, message, observation, discard_tool_batch)
  local output = {
    message = message,
    observation = observation,
    discard_tool_batch = self:token(discard_tool_batch),
  }
  local frame = top_frame(self, id)
  if frame then
    frame.outputs[#frame.outputs + 1] = output
  else
    self.runtime_done(id, { outputs = { output }, status = "ok" })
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

function M:on_emit(id, message, generation, observation, discard_tool_batch)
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
    self:output(id, message, observation, discard_tool_batch)
  end
end

-- ---- runtime entry points --------------------------------------------------

-- Construct the node instance. The runtime calls this at the node's first
-- complete input, before publishing that firing.
function M:open(record)
  if self.instances[record.id] then return true end
  local emit = self:emitter(record.id)
  local instance, err
  self.alive[record.id] = true
  self:collect(record.id, nil, function()
    instance, err = self.construct_instance(record, emit)
  end, false)
  if err or not instance then
    self.alive[record.id] = nil
    return nil, err
  end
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
  self:collect(id, activation.firing_id, function()
    return instance.deliver(factory_activation(self, activation))
  end, true)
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
  -- A steer only queues messages; the turn reads them in its own firing.
  self:collect(id, nil, function() accepted = instance.handle_steer(message) == true end, false)
  return accepted
end

-- Cancel every open capability owned by a dying node, then let its instance
-- clear local state, then forget it.
function M:kill(id)
  self.alive[id] = nil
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
end

-- ---- capabilities ----------------------------------------------------------

function M:on_capability_invoke(id, message)
  local request_id = self.correlation:open(id, message.ref)
  local tracked = self.correlation:peek(request_id)
  tracked.cancel_group = message.cancel_group
  -- The reply belongs to the firing that asked.
  tracked.firing_id = self:current_firing(id)
    or (type(message.tool_slot) == "table" and message.tool_slot.firing_id or nil)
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
  if invocation and type(message.deferred_input) == "string" then
    tracked.deferred_input = message.deferred_input
    invocation.deferred_reply = true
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
    self:collect(entry.requester, entry.firing_id, function() instance.handle_observation(response) end, false)
  end
  return true
end

-- Trusted host call only. Do not deliver a reply or settle the firing. The
-- returned event is the ordinary MAG diagnostic, not yet run-stamped.
function M:record_prepared_write(id, output)
  local entry = self.correlation:peek(id)
  if not entry or not entry.prepared_write_slot or entry.deferred_input then return nil end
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
  self:collect(entry.requester, entry.firing_id, function()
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
  end, false)
  if entry.deferred_input and response.completion_delivery == "async" and not response.error then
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
    if not pending or not pending.deferred_input then return false end
    if not pending.early_reply then pending.early_reply = reply end
    return true
  end
  self.deferred_replies[reply.id] = nil
  if reply.disposition == "discard" then return true end
  -- The reply enters the graph through the input node the requester named;
  -- the runtime admits it and reports the receipt.
  if self.live(entry.requester) and reply.disposition == "deliver" then
    self.admissions[#self.admissions + 1] = {
      id = reply.id, actor = entry.deferred_input, value = reply.value,
    }
  else
    self:deferred_receipt(reply, false)
  end
  return true
end

-- The deferred replies that may enter the graph since the last take, in
-- order: `{ id, actor, value }`.
function M:take_admissions()
  local admissions = self.admissions
  self.admissions = {}
  return admissions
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

-- Work outside the node (a compaction continuation) resumes the node in the
-- firing it started in; what `continue` returns is the node's completion.
function M:resume_work(id, firing_id, continue)
  self:collect(id, firing_id, continue, false)
end

return M
