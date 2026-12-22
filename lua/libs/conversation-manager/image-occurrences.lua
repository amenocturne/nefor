local action = require("nefor.action_protocol")
local tool = require("nefor.tool_protocol")
local protocol = require("nefor.conversation_protocol")
local model_context = require("libs.model-context")
local domain = require("libs.conversation-manager.domain")

local action_image = require("libs.action-image")
local M = {}

local function media_slot(fact)
  if type(fact) ~= "table" then return end
  if fact.kind == "tool_result_recorded" then return fact, "result" end
  if fact.kind == "content_chunk_appended" and type(fact.chunk) == "table"
      and fact.chunk.kind == "structured" then return fact.chunk, "data" end
end

function M.is_action_image(body)
  return body.kind == action.result.kind and type(body.image_occurrence) == "string"
    and body.image_occurrence ~= "" and model_context.is_image_media(body.output)
end

function M.is_image_metadata(value)
  return type(value) == "table" and value.type == "media" and value.data == nil
    and type(value.media_type) == "string" and value.media_type:sub(1, 6) == "image/"
end

function M.image_metadata(image)
  return { type = image.type, media_type = image.media_type, filename = image.filename }
end

function M.recorded_event(event)
  local copy = domain.copy(event)
  local owner, field = media_slot(copy)
  owner[field] = M.image_metadata(owner[field])
  return copy
end

local function nonempty(value) return type(value) == "string" and value ~= "" end

local function media(fact)
  local owner, field = media_slot(fact)
  return owner and owner[field]
end

local function claims_image(value)
  return type(value) == "table" and value.type == "media"
    and (value.occurrence ~= nil or (type(value.media_type) ~= "string" and value.data == nil)
      or (type(value.media_type) == "string" and value.media_type:sub(1, 6) == "image/"))
end

function M.has_acceptance(body)
  return body.image_acceptance ~= nil or body.image_append_occurrence ~= nil
    or (claims_image(media(body.event)) and not model_context.is_image_media(media(body.event)))
end

function M.is_image_append(body)
  return body.kind == protocol.fact_append.kind and claims_image(media(body.fact))
end

function M.is_action_request(body)
  return body.kind == action.request.kind and body.operation == "read_image" and body.image_reference == true
end

-- Whether `observe` can learn anything from a row.
function M.observes(body)
  local kind = body.kind
  if type(kind) ~= "string" then return false end
  if kind == protocol.fact_append.kind then return M.is_image_append(body) end
  if kind == action.request.kind then return M.is_action_request(body) end
  if kind == action.result.kind then return nonempty(body.image_occurrence) end
  if kind == tool.result.kind then return model_context.is_image_reference(body.output) end
  return body.name == "read_image"
end

local function key_for(from, id)
  return #from .. ":" .. from .. id
end

function M.new(lookup_conversation)
  -- Keep identity and deduplication global, without retaining transient bytes.
  local attempts, tokens, used_actions, accepted = {}, {}, {}, {}
  local fold = {}

  function fold:reset()
    attempts, tokens, used_actions, accepted = {}, {}, {}, {}
  end

  -- Request/correlation IDs can restart with the process. The action token
  -- and append ID identify persisted occurrences, not the pending route IDs.
  function fold:observe(lane, body, from)
    if not lane or not nonempty(from) then return end
    local requests, routes, actions, pending = lane.requests, lane.routes, lane.actions, lane.pending
    if M.is_action_request(body) and nonempty(body.id) and nonempty(body.executor) then
      local key = key_for(from, body.id)
      if requests[key] ~= nil then requests[key] = false else
        local source = body.tool_source
        local route = type(source) == "table" and nonempty(source.name) and nonempty(source.id)
          and routes[key_for(source.name, source.id)]
        requests[key] = { executor = body.executor, tool_source = source, route = route }
      end
    end
    if type(body.kind) == "string" and tool.has_addressed_kind(body.kind, tool.invoke)
        and body.name == "read_image" and nonempty(body.id) and nonempty(body.caller_id)
        and type(body.invocation) == "table" and body.invocation.capability_id == body.caller_id then
      local source = body.kind:sub(1, -#tool.invoke.kind - 2)
      local key = key_for(source, body.id)
      if routes[key] ~= nil then routes[key] = false
      else routes[key] = { gate = from, source = source, correlation = body.caller_id, invocation = body.invocation } end
    end
    local direct = action_image.direct_route(body, from)
    if direct then
      local key = key_for(direct, body.id)
      if routes[key] ~= nil then routes[key] = false
      else routes[key] = { direct = true, correlation = body.id, invocation = body.invocation } end
    end
    if body.kind == tool.result.kind and model_context.is_image_reference(body.output)
        and body.error == nil and body.error_code == nil and nonempty(body.id) then
      local settled = actions[body.output.occurrence]
      if settled and tokens[body.output.occurrence] ~= false then
        local route = routes[key_for(from, body.id)]
        if route and settled.route == nil and domain.equal(settled.reference, body.output)
            and (not route.direct or (body.name == "read_image" and type(settled.tool_source) == "table"
              and settled.tool_source.name == from and settled.tool_source.id == body.id
              and settled.dispatched == route)) then
          routes[key_for(from, body.id)] = nil
          settled.route = route
          settled.source.source, settled.source.source_call = from, body.id
          settled.source.tool_call_id = route.invocation.tool_call_id
          if route.direct then settled.source.correlation = route.correlation end
        elseif settled.route and not settled.route.direct and from == settled.route.gate and body.id == settled.route.correlation
            and body.name == "read_image" and domain.equal(settled.reference, body.output) then
          if settled.source.correlation then
            tokens[body.output.occurrence] = false
            if used_actions[body.output.occurrence] then return domain.error("ambiguous_image_occurrence", {}) end
          else
            settled.source.gate, settled.source.correlation = from, body.id
          end
        end
      end
    end
    if body.kind == action.result.kind and nonempty(body.image_occurrence) then
      local request = nonempty(body.caller) and nonempty(body.id) and requests[key_for(body.caller, body.id)]
      local token = body.image_occurrence
      if tokens[token] ~= nil then
        tokens[token] = false
        if used_actions[token] then return domain.error("ambiguous_image_occurrence", {}) end
      else
        tokens[token] = true
      end
      if tokens[token] == true and M.is_action_image(body) and nonempty(from) and nonempty(body.id) and nonempty(body.caller)
          and body.error == nil and body.error_code == nil and request and request.executor == from then
        requests[key_for(body.caller, body.id)] = nil
        local reference = M.image_metadata(body.output)
        reference.occurrence = token
        actions[token] = { image = body.output, reference = reference, tool_source = request.tool_source,
          dispatched = request.route,
          source = { executor = from, id = body.id, caller = body.caller, token = token } }
      end
    end
    if not M.is_image_append(body) then return end
    local fact = body.fact
    if not nonempty(fact.event_id) or not nonempty(fact.conversation_id) or not nonempty(from) then
      return
    end
    local value = media(fact)
    local token = model_context.is_image_reference(value) and value.occurrence or nil
    local id = token or body.image_append_id
    if not nonempty(id) then return end
    local key = key_for(from, id)
    if attempts[key] then return domain.error("ambiguous_image_occurrence", {}) end
    local settled = token and actions[token]
    local attempt = { fact = fact, identity = { from = from, id = id }, action = settled }
    if settled and settled.source.correlation then
      attempt.source = domain.copy(settled.source)
    end
    attempts[key] = true
    -- Outcomes from the conversation writer follow append order even when
    -- other append requests are already queued ahead of those outcomes.
    local queue = pending[fact.event_id] or { first = 1, last = 0 }
    pending[fact.event_id] = queue
    queue.last = queue.last + 1
    queue[queue.last] = attempt
    return attempt
  end

  function fold:prepare(attempt)
    local fact = attempt.fact
    local value = media(fact)
    if model_context.is_image_media(value) and value.occurrence == nil then return fact end
    if not model_context.is_image_reference(value) then return domain.error("invalid_image_occurrence", {}) end
    if tokens[value.occurrence] == false then
      return domain.error("ambiguous_image_occurrence", {})
    end
    if not attempt.source then return domain.error("missing_image_occurrence", {}) end
    local invocation = attempt.action.route.invocation
    local conversation = lookup_conversation and lookup_conversation(fact.conversation_id)
    local exchange = conversation and conversation.exchange_by_id[fact.exchange_id]
    if fact.kind ~= "tool_result_recorded" or invocation.conversation_id ~= fact.conversation_id
        or invocation.turn_id ~= fact.turn_id or invocation.run_id ~= fact.run_id
        or not domain.equal(attempt.action.reference, value) then
      return domain.error("image_occurrence_mismatch", {})
    end
    if not nonempty(attempt.source.tool_call_id) or not exchange
        or exchange.tool_call_id ~= attempt.source.tool_call_id then
      return domain.error("image_exchange_mismatch", { exchange_id = fact.exchange_id })
    end
    if used_actions[value.occurrence] and used_actions[value.occurrence] ~= fact.event_id then
      return domain.error("ambiguous_image_occurrence", {})
    end
    local image = attempt.action.image
    local restored = domain.copy(fact)
    local dst, field = media_slot(restored)
    dst[field] = image
    return restored
  end

  function fold:receipt(attempt)
    return { append = attempt.identity, source = attempt.source }
  end

  local function take(lane, event, receipt)
    if type(event) ~= "table" or not nonempty(event.event_id) or type(receipt) ~= "table" then
      return domain.error("invalid_image_occurrence", {})
    end
    local pending = lane and lane.pending
    local queue = pending and pending[event.event_id]
    local attempt = queue and queue[queue.first]
    if not attempt then return domain.error("missing_image_occurrence", {}) end
    if event.conversation_id ~= attempt.fact.conversation_id or not domain.equal(receipt.append, attempt.identity) then
      return domain.error("image_occurrence_mismatch", {})
    end
    queue[queue.first] = nil
    queue.first = queue.first + 1
    if queue.first > queue.last then pending[event.event_id] = nil end
    return attempt
  end

  function fold:reject(lane, body)
    if body.image_acceptance == nil then return end
    local attempt, err = take(lane, body, body.image_acceptance)
    if attempt and not domain.equal(body.image_acceptance, fold:receipt(attempt)) then
      return { code = "image_occurrence_mismatch", context = {} }
    end
    return err
  end

  function fold:resolve(lane, body)
    local event = body.event
    local value = media(event)
    if body.image_acceptance == nil and body.image_append_occurrence == nil then
      if not claims_image(value) or (model_context.is_image_media(value) and value.occurrence == nil) then return event end
      return domain.error("invalid_image_occurrence", {})
    end
    if body.image_append_occurrence ~= nil then return domain.error("invalid_image_occurrence", {}) end
    local attempt, err = take(lane, event, body.image_acceptance)
    if not attempt then return nil, err end
    local fact
    fact, err = self:prepare(attempt)
    if not fact then return nil, err end
    if not domain.equal(body.image_acceptance, self:receipt(attempt)) then
      return domain.error("image_occurrence_mismatch", {})
    end
    if fact.sequence ~= nil then return domain.error("invalid_image_occurrence", {}) end
    local wire = fact == attempt.fact and M.recorded_event(fact) or domain.copy(attempt.fact)
    wire.sequence = event.sequence
    if not domain.equal(wire, event) then return domain.error("image_occurrence_mismatch", {}) end
    local restored = domain.copy(fact)
    restored.sequence = event.sequence
    local prior = accepted[event.event_id]
    if body.duplicate == true then
      if not domain.equal(prior, restored) then return domain.error("image_occurrence_mismatch", {}) end
    elseif prior then
      return domain.error("ambiguous_image_occurrence", {})
    end
    if attempt.action then
      local token = attempt.action.source.token
      if used_actions[token] and used_actions[token] ~= event.event_id then
        return domain.error("ambiguous_image_occurrence", {})
      end
    end
    return restored, nil, function()
      accepted[event.event_id] = restored
      if attempt.action then used_actions[attempt.action.source.token] = event.event_id end
    end
  end

  return fold
end

return M
