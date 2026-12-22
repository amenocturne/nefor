local conversation_protocol = require("nefor.conversation_protocol")
local session_protocol = require("nefor.session_protocol")
local json_decode = require("core.json_decode")
local provider_protocol = require("nefor.provider_protocol")
local manager = require("libs.conversation-manager")
local domain = manager.domain
local projection = require("libs.conversation-manager.projection")
local service_lib = require("libs.conversation-manager.service")
local evidence = require("libs.conversation-manager.image-evidence")
local replay = require("libs.sessions.replay")
local images = require("libs.conversation-manager.image-occurrences")

local M = {}

local function nonempty(value)
  return type(value) == "string" and value ~= ""
end

local function projection_delta(event, change)
  return conversation_protocol.projection_delta {
    conversation_id = event.conversation_id,
    sequence = event.sequence,
    change = change,
  }
end

local function fold_recorded(store, media, body, lane)
  local event, err, commit = media:resolve(lane, body)
  if err then return nil, nil, err end
  local conversation, apply_error, duplicate = store:apply_recorded(event)
  if conversation and commit then commit() end
  if not conversation or duplicate then return nil, nil, apply_error end
  return event, conversation, apply_error
end

local function recorded_authority(body, from)
  return from == "conversation-manager" or not images.has_acceptance(body)
end

local function project_recorded(event, session_id, send)
  if event.kind == "active_selected" then
    send(conversation_protocol.active_changed {
      session_id = session_id,
      conversation_id = event.conversation_id,
      sequence = event.sequence,
    })
  end
end

local function encode_event(json, ts, body)
  return json.encode { type = "event", from = "conversation-manager", ts = ts, body = body }
end

local function decode_event(entry)
  if type(entry.payload) ~= "string" or entry.payload == "" then return end
  local decoded
  if entry.historical then decoded = evidence.saved(entry.payload) else decoded = json_decode.owned(entry.payload) end
  if type(decoded) == "table" and type(decoded.body) == "table" then return decoded end
end

local function imported_fact(entry, body, json_null)
  return (entry.target == nil or entry.target == json_null)
    and type(body) == "table" and body.kind == conversation_protocol.fact_recorded.kind
end

-- Use the same reducer as the bus fold, but do not expose partial state if
-- any row is rejected. After admission, each subscriber folds the bus itself.
function M.validate_import(rows)
  local json_null = nefor.json.decode("null")
  local store = manager.new()
  local media = images.new(function(id) return store:peek(id) end)
  local saved_lane = evidence.saved_reader(json_null)
  for index, entry in ipairs(rows) do
    if type(entry.payload) == "string" and entry.payload ~= "" then
      local decoded = evidence.saved(entry.payload)
      local body = decoded and decoded.body
      if (entry.target == nil or entry.target == json_null) and body then
        local lane = saved_lane(entry, decoded)
        local _, err = media:observe(lane, body, decoded.from)
        if (decoded.from == "conversation-manager" or not images.has_acceptance(body)) and not err then
          if body.kind == conversation_protocol.fact_rejected.kind then
            err = media:reject(lane, body)
          elseif imported_fact(entry, body, json_null) then
            local event, commit
            event, err, commit = media:resolve(lane, body)
            if not err then
              local _
              _, err = store:apply_recorded(event)
              if not err and commit then commit() end
            end
          end
        elseif imported_fact(entry, body, json_null) then
          err = err or { code = "invalid_recorded_authority" }
        end
        if err then
          return nil, string.format("conversation fact rejected at line %d: %s", index + 1, err.code)
        end
      end
    end
  end
  return true
end

function M.build(options)
  options = options or {}
  local json = options.json or nefor.json
  local now = options.now or function() return nefor.engine.now() end
  local emit = options.emit or function(payload) nefor.engine.send(payload) end
  local classify = evidence.reader()

  local service = options.service or service_lib.new()
  local store = service:writer()
  local media = images.new(function(id) return store:owned(id) end)
  local reader = service:reader()
  local session_id = nil
  local active_session
  -- A seeded cold opening adopts the already-folded prefix.
  local import_opening = options.read_imported and options.resume_id
  local active_conversation_id = nil
  local active_invocations = {}

  local function encode(body)
    return encode_event(json, now(), body)
  end

  local function send(body) emit(encode(body)) end

  local function reject(fact, e, acceptance)
    send(conversation_protocol.fact_rejected {
      event_id = type(fact) == "table" and fact.event_id or nil,
      conversation_id = type(fact) == "table" and fact.conversation_id or nil,
      request_id = type(fact) == "table" and fact.request_id or nil,
      code = e.code, image_acceptance = acceptance,
      context = domain.copy(e.context),
    })
  end

  local function diagnose(event, e)
    send(conversation_protocol.diagnostic {
      level = "error",
      code = e.code,
      event_id = type(event) == "table" and event.event_id or nil,
      conversation_id = type(event) == "table" and event.conversation_id or nil,
      context = domain.copy(e.context),
    })
  end

  local function reset(next_session_id)
    store:reset()
    media:reset()
    active_invocations = {}
    session_id = next_session_id
    active_conversation_id = nil
  end

  local function recorded_fact(event, duplicate, attempt)
    local wire_event = event
    if attempt then
      wire_event = attempt.action and domain.copy(attempt.fact) or images.recorded_event(event)
      wire_event.sequence = event.sequence
    end
    return conversation_protocol.fact_recorded {
      event = wire_event, duplicate = duplicate, session_id = session_id,
      image_acceptance = attempt and media:receipt(attempt) or nil,
    }
  end


  local function publish_recorded(event, duplicate, conversation, previous_tool_call_id, attempt)
    send(recorded_fact(event, duplicate, attempt))
    if not duplicate then
      local delta = projection_delta(event, projection.wire_change(conversation, event, previous_tool_call_id))
      send(delta)
    end
  end

  local function append_fact(fact, attempt)
    local previous_tool_call_id
    if type(fact) == "table" and fact.kind == "tool_call_completed" then
      local conversation = store:owned(fact.conversation_id)
      local exchange = conversation and conversation.exchange_by_id[fact.exchange_id]
      previous_tool_call_id = exchange and exchange.tool_call_id
    end
    local conversation, e, duplicate, event = store:append(fact)
    if not conversation then reject(fact, e, attempt and media:receipt(attempt)); return nil, nil, nil, e end
    publish_recorded(event, duplicate, conversation, previous_tool_call_id, attempt)
    return conversation, duplicate, event
  end

  local function handle_append(body, attempt, observation_error)
    if observation_error then reject(body.fact, observation_error); return end
    if not attempt then
      if images.is_image_append(body) then reject(body.fact, { code = "invalid_image_occurrence" }); return end
      append_fact(body.fact)
      return
    end
    local fact, e = media:prepare(attempt)
    if e then reject(body.fact, e, media:receipt(attempt)); return end
    append_fact(fact, attempt)
  end

  local function handle_recorded(body, lane, imported)
    local event, _, err = fold_recorded(store, media, body, lane)
    if err and not imported then diagnose(body.event, err) end
    if not event then return end
    if event.kind == "active_selected" then active_conversation_id = event.conversation_id end
    if not imported then project_recorded(event, session_id, send) end
  end

  local function handle_tool_result(body, private_opening)
    local reply = conversation_protocol.tool_result_reply {
      request_id = body.request_id,
      conversation_id = body.conversation_id,
      tool_call_id = body.tool_call_id,
    }
    if not nonempty(body.request_id) or not nonempty(body.conversation_id) or not nonempty(body.tool_call_id) then
      reply.error = { code = "invalid_tool_result_request" }
    else
      local text, code, artifact_path = reader:tool_result_text(body.conversation_id, body.tool_call_id)
      if code then
        reply.error = { code = code }
      else
        reply.text = text
        -- The native existence check cannot distinguish missing from inaccessible.
        if artifact_path and not nefor.fs.exists(artifact_path) then
          reply.full_tool_output_unavailable = true
        end
      end
    end
    options.inspector_transport.publish_reply(reply, private_opening)
  end

  local function handle_context(body)
    local active_lead = body.scope == "active_lead"
    if not nonempty(body.request_id) or (not active_lead and not nonempty(body.conversation_id)) then
      send(conversation_protocol.query_rejected { request_id = body.request_id, code = "invalid_context_request" })
      return
    end
    local conversation_id, last_generation
    if active_lead then
      local conversation = active_conversation_id and store:owned(active_conversation_id)
      if conversation and conversation.provenance.surface == "lead" then
        conversation_id = active_conversation_id
        for i = #conversation.turns, 1, -1 do
          local provenance = conversation.turns[i].provenance
          if nonempty(provenance.provider) and nonempty(provenance.model) then
            -- A recorded provider/model pair owns the entire selection. A
            -- missing effort must not inherit conversation-level provenance.
            last_generation = {
              provider = provenance.provider,
              model = provenance.model,
              reasoning_effort = nonempty(provenance.reasoning_effort) and provenance.reasoning_effort or nil,
            }
            break
          end
        end
      end
    else
      conversation_id = body.conversation_id
    end
    local context = conversation_id and reader:context(conversation_id,
      { provider = last_generation and last_generation.provider or body.provider,
        model = last_generation and last_generation.model or body.model, view = body.view, turn_id = body.turn_id }) or nil
    if context and type(body.min_watermark) == "number" and context.watermark < body.min_watermark then
      send(conversation_protocol.query_rejected { request_id = body.request_id,
        code = "conversation_watermark_stale" })
      return
    end
    send(conversation_protocol.context_snapshot {
      request_id = body.request_id,
      conversation_id = conversation_id,
      found = context ~= nil,
      context = context,
      last_generation = last_generation,
    })
  end

  local function handle_rewind_request(body)
    if not nonempty(body.request_id) or not nonempty(body.conversation_id)
        or not nonempty(body.message_id) or type(body.expected_head) ~= "table" then
      send(conversation_protocol.rewind_rejected { request_id = body.request_id,
        conversation_id = body.conversation_id, code = "invalid_rewind_request" })
      return
    end
    if body.conversation_id ~= active_conversation_id then
      send(conversation_protocol.rewind_rejected { request_id = body.request_id,
        conversation_id = body.conversation_id, code = "inactive_conversation" })
      return
    end
    local current = store:owned(body.conversation_id)
    local target = current and current.message_by_id[body.message_id]
    local conversation, e, duplicate, event = store:append({
      event_id = "rewind:" .. body.request_id,
      conversation_id = body.conversation_id,
      kind = "rewind_committed",
      request_id = body.request_id,
      target_history_id = target and domain.copy(target.history_id),
      expected_head = domain.copy(body.expected_head),
    })
    if not conversation then
      send(conversation_protocol.rewind_rejected { request_id = body.request_id,
        conversation_id = body.conversation_id, code = e.code,
        context = domain.copy(e.context), message = e.message })
      return
    end
    publish_recorded(event, duplicate, conversation)
    send(conversation_protocol.rewind_committed { request_id = body.request_id,
      conversation_id = body.conversation_id, sequence = event.sequence, duplicate = duplicate })
  end

  local function handle_compaction_request(body)
    if not nonempty(body.request_id) or not nonempty(body.conversation_id) or not nonempty(body.provider) then
      send(conversation_protocol.query_rejected { request_id = body.request_id, code = "invalid_compaction_request" })
      return
    end
    local conversation = store:owned(body.conversation_id)
    if not conversation then
      reject({ event_id = "compaction:" .. body.request_id .. ":requested", conversation_id = body.conversation_id },
        { code = "conversation_not_found", context = { request_id = body.request_id } })
      send(conversation_protocol.context_compact_rejected { request_id = body.request_id,
        conversation_id = body.conversation_id, code = "conversation_not_found" })
      return
    end
    local accepted, duplicate, event, failure = append_fact({
      event_id = "compaction:" .. body.request_id .. ":requested",
      conversation_id = body.conversation_id,
      kind = "context_compaction_requested",
      turn_id = body.turn_id,
      request_id = body.request_id,
      history_cutoff = body.history_cutoff,
      epoch_id = body.epoch_id, history_id = domain.copy(body.history_id),
      context_watermark = body.context_watermark, trigger = body.trigger, tool_call_id = body.tool_call_id,
      provider = body.provider,
      model = body.model,
      provider_options = domain.copy(body.provider_options),
    })
    if accepted then
      send(conversation_protocol.context_compact_accepted { request_id = body.request_id,
        conversation_id = body.conversation_id, sequence = event.sequence, duplicate = duplicate })
      return
    end
    send(conversation_protocol.context_compact_rejected { request_id = body.request_id,
      conversation_id = body.conversation_id, code = failure.code, context = domain.copy(failure.context) })
  end

  local function fail_compaction(conversation_id, op, failure)
    return append_fact({ kind = "context_compaction_failed",
      event_id = "compaction:" .. op.request_id .. ":failed",
      conversation_id = conversation_id, request_id = op.request_id,
      epoch_id = op.epoch_id, history_id = domain.copy(op.history_id),
      provider = op.provider, model = op.model, error = failure,
    })
  end

  -- The process that ran it is gone, so a compaction still pending when a saved
  -- session has been read can never finish, and would block every later turn.
  local function fail_abandoned_compactions()
    for _, conversation in ipairs(store:list_owned()) do
      local op = domain.pending_compaction(conversation)
      if op then
        fail_compaction(conversation.id, op, { code = "compaction_interrupted",
          message = "Nefor stopped before this compaction finished. The full conversation is kept." })
      end
    end
  end

  local function handle_compaction_terminal(body, kind)
    if not nonempty(body.request_id) or not nonempty(body.conversation_id) then
      send(conversation_protocol.query_rejected { request_id = body.request_id, code = "invalid_compaction_terminal" })
      return
    end
    local accepted, _, _, failure = append_fact({
      event_id = "compaction:" .. body.request_id .. ":" .. (kind == "context_compaction_completed" and "completed" or "failed"),
      conversation_id = body.conversation_id,
      kind = kind,
      request_id = body.request_id,
      epoch_id = body.epoch_id, history_id = domain.copy(body.history_id),
      provider = body.provider, model = body.model,
      checkpoint = domain.copy(body.checkpoint), compatibility = domain.copy(body.compatibility),
      optional_usage = domain.copy(body.optional_usage),
      error = domain.copy(body.error),
    })
    if not accepted then
      -- A rejected completion is not a successful checkpoint. Settle only the
      -- matching live operation; stale/unrelated terminals cannot cancel it.
      local conversation = store:owned(body.conversation_id)
      local op = conversation and conversation.compaction_by_id[body.request_id]
      if op and op.status == "pending" and body.epoch_id == op.epoch_id
          and domain.equal(body.history_id, op.history_id)
          and body.provider == op.provider and body.model == op.model then
        fail_compaction(body.conversation_id, op, { code = "compaction_commit_rejected",
          message = failure.code, context = domain.copy(failure.context) })
      end
    end
  end

  local function handle_notice(body, kind)
    local conversation_id = body.conversation_id
    local c = store:owned(conversation_id)
    if not c then
      send(conversation_protocol.context_notice_rejected { command_id = body.command_id, request_id = body.request_id,
        notice_id = body.notice_id, conversation_id = conversation_id, code = "conversation_not_found" })
      return
    end
    local fact = domain.copy(body.notice_data or {})
    for _, field in ipairs({ "notice_id", "epoch_id", "message_id", "request_id", "provider", "model",
        "context_watermark", "expected_watermark", "text", "history_id", "response_id" }) do
      if body[field] ~= nil then fact[field] = domain.copy(body[field]) end
    end
    fact.kind = kind; fact.conversation_id = conversation_id
    fact.turn_id = body.turn_id
    fact.notice_id = fact.notice_id or ("notice:" .. c.id .. ":" .. tostring(body.expected_watermark))
    fact.message_id = fact.message_id or (fact.notice_id .. ":message")
    fact.provider = fact.provider or c.provenance.provider
    fact.model = fact.model or c.provenance.model
    fact.epoch_id = fact.epoch_id or domain.policy_state(c).epoch_id
    local notice = c.notice_by_id[fact.notice_id]
    local inclusion = notice and notice.inclusions and notice.inclusions[fact.request_id]
    if kind == "context_notice_delivered" and inclusion then
      fact.context_watermark = fact.context_watermark or inclusion.context_watermark
    end
    fact.history_id = fact.history_id or domain.copy(inclusion and inclusion.history_id or c.head)
    fact.event_id = body.event_id or (fact.notice_id .. ":" .. kind .. ":" .. tostring(body.request_id or body.expected_watermark))
    local after, e, duplicate, event = store:append(fact)
    if not after then
      reject(fact, e)
      send(conversation_protocol.context_notice_rejected { command_id = body.command_id, request_id = body.request_id,
        notice_id = fact.notice_id, conversation_id = conversation_id, code = e.code })
      return
    end
    publish_recorded(event, duplicate, after)
    local receipt = { kind = "Accepted", notice_id = fact.notice_id, message_id = fact.message_id,
      epoch_id = fact.epoch_id, watermark = event.sequence }
    send(conversation_protocol.context_notice_accepted { command_id = body.command_id, request_id = body.request_id,
      conversation_id = conversation_id, expected_watermark = body.expected_watermark, operation = kind, receipt = receipt, duplicate = duplicate })
  end

  local function handle_compaction_cancel(body)
    local c = store:owned(body.conversation_id)
    local op = c and c.compaction_by_id[body.request_id]
    if not op or op.status ~= "pending" then
      send(conversation_protocol.context_compact_rejected { request_id = body.request_id,
        conversation_id = body.conversation_id, code = "compaction_request_not_pending" })
      return
    end
    local after, duplicate, event = fail_compaction(body.conversation_id, op,
      { code = "compaction_interrupted", message = body.reason or "Compaction interrupted" })
    if not after then
      send(conversation_protocol.context_compact_rejected { request_id = body.request_id,
        conversation_id = body.conversation_id, code = "compaction_rejected" })
      return
    end
    send(conversation_protocol.context_compact_cancelled { conversation_id = body.conversation_id,
      request_id = body.request_id, sequence = event.sequence, duplicate = duplicate })
  end

  local function handle_active_set(body)
    if not nonempty(body.request_id) or not nonempty(body.conversation_id) then
      send(conversation_protocol.query_rejected { request_id = body.request_id, code = "invalid_active_request" })
      return
    end
    if not store:owned(body.conversation_id) then
      send(conversation_protocol.query_rejected { request_id = body.request_id, code = "conversation_not_found" })
      return
    end
    local _, duplicate, event = append_fact({
      event_id = body.event_id or ("active:" .. body.request_id),
      conversation_id = body.conversation_id,
      kind = "active_selected",
    })
    if event and not duplicate then
      active_conversation_id = body.conversation_id
      send(conversation_protocol.active_changed {
        request_id = body.request_id,
        session_id = session_id,
        conversation_id = active_conversation_id,
        sequence = event.sequence,
      })
    end
  end

  local rejection_types = {
    invoke = provider_protocol.invoke_rejected,
    cancel = provider_protocol.cancel_rejected,
    event = provider_protocol.event_rejected,
  }

  local function provider_rejection(action, body, code, context)
    send(rejection_types[action] {
      request_id = type(body) == "table" and body.request_id or nil,
      conversation_id = type(body) == "table" and body.conversation_id or nil,
      provider = type(body) == "table" and body.provider or nil,
      code = code,
      context = domain.copy(context),
    })
  end

  local function valid_provider_address(body)
    return nonempty(body.request_id) and nonempty(body.conversation_id)
      and nonempty(body.provider)
  end

  local invocation_fields = {
    "model", "tools", "reasoning_effort", "provider_options", "output_schema",
    "tool_specs", "approval_policy", "invocation", "notice_id", "epoch_id",
  }

  local function handle_provider_invoke(body)
    if not valid_provider_address(body) then
      provider_rejection("invoke", body, "invalid_provider_invoke_request")
      return
    end
    local conversation = store:owned(body.conversation_id)
    if not conversation then
      provider_rejection("invoke", body, "conversation_not_found")
      return
    end
    if type(body.context_watermark) == "number" and conversation.last_sequence < body.context_watermark then
      provider_rejection("invoke", body, "conversation_watermark_stale")
      return
    end
    local pending = domain.pending_compaction(conversation)
    if pending then
      provider_rejection("invoke", body, "compaction_pending", { request_id = pending.request_id })
      return
    end
    local prior = active_invocations[body.request_id]
    if prior then
      provider_rejection("invoke", body, "provider_request_id_conflict", {
        existing_conversation_id = prior.conversation_id,
        existing_provider = prior.provider,
      })
      return
    end

    active_invocations[body.request_id] = {
      conversation_id = body.conversation_id,
      provider = body.provider,
      model = body.model,
    }
    local invocation = provider_protocol.generate {
      request_id = body.request_id,
      conversation_id = body.conversation_id,
      provider = body.provider,
      watermark = conversation.last_sequence,
    }
    for _, field in ipairs(invocation_fields) do
      if body[field] ~= nil then invocation[field] = domain.copy(body[field]) end
    end
    send(invocation)
  end

  local function matching_invocation(action, body)
    if not nonempty(body.request_id) or not nonempty(body.provider) then
      provider_rejection(action, body, "invalid_provider_" .. action .. "_request")
      return nil
    end
    local active = active_invocations[body.request_id]
    if not active then
      provider_rejection(action, body, "provider_request_not_found")
      return nil
    end
    if active.provider ~= body.provider
        or (body.conversation_id ~= nil and active.conversation_id ~= body.conversation_id) then
      provider_rejection(action, body, "provider_request_mismatch", {
        expected_conversation_id = active.conversation_id,
        expected_provider = active.provider,
      })
      return nil
    end
    return active
  end

  local function handle_provider_cancel(body)
    local active = matching_invocation("cancel", body)
    if not active then return end
    active_invocations[body.request_id] = nil
    send(provider_protocol.cancel {
      request_id = body.request_id,
      conversation_id = active.conversation_id,
      provider = body.provider,
    })
  end

  local terminal_provider_events = { completed = true, result = true, failed = true, error = true, interrupted = true }
  local provider_event_reserved = {
    kind = true, request_id = true, conversation_id = true, provider = true,
    event = true,
    messages = true, history = true, conversation_context = true,
    input = true, request = true, system = true, tool_specs = true,
  }

  local function handle_provider_event(body)
    local active = matching_invocation("event", body)
    if not active then return end
    if not nonempty(body.event) then
      provider_rejection("event", body, "invalid_provider_event")
      return
    end
    local event = provider_protocol.event {
      request_id = body.request_id,
      conversation_id = active.conversation_id,
      provider = body.provider,
      event = body.event,
    }
    for field, value in pairs(body) do
      if not provider_event_reserved[field] then event[field] = domain.copy(value) end
    end
    local measured = require("nefor.context_usage").measurement(body.latest_response_usage)
    if measured and (active.model == nil or body.model == nil or active.model == body.model)
        and (body.event == "usage" or body.event == "completed" or body.event == "result") then
      active.measurement_index = (active.measurement_index or 0) + 1
      append_fact({ kind = "response_usage_recorded",
        event_id = "response-usage:" .. body.request_id .. ":" .. active.measurement_index,
        conversation_id = active.conversation_id, request_id = body.request_id,
        provider = body.provider, model = body.model or active.model,
        latest_response_usage = measured })
    end
    send(event)
    if terminal_provider_events[body.event] then active_invocations[body.request_id] = nil end
  end

  local provider_handler = require("nefor.message_type").receiver {
    [provider_protocol.invoke_requested] = handle_provider_invoke,
    [provider_protocol.cancel_requested] = handle_provider_cancel,
    [provider_protocol.event_reported] = handle_provider_event,
  }

  local catch_up_handler = require("nefor.message_type").receiver {
    [conversation_protocol.fact_recorded] = function(body, from, lane)
      if recorded_authority(body, from) then handle_recorded(body, lane) end
    end,
    [conversation_protocol.fact_rejected] = function(body, from, lane)
      if from ~= "conversation-manager" then return end
      local err = media:reject(lane, body)
      if err then diagnose(body, err) end
    end,
  }

  local conversation_handler = require("nefor.message_type").receiver {
    [conversation_protocol.context_request] = handle_context,
    [conversation_protocol.active_set] = handle_active_set,
    [conversation_protocol.rewind_request] = handle_rewind_request,
    [conversation_protocol.context_notice_append] = function(body) handle_notice(body, "context_notice_appended") end,
    [conversation_protocol.context_notice_bind] = function(body) handle_notice(body, "context_notice_included") end,
    [conversation_protocol.context_notice_acknowledge] = function(body) handle_notice(body, "context_notice_delivered") end,
    [conversation_protocol.context_compact_cancel] = handle_compaction_cancel,
    [conversation_protocol.context_compact_request] = handle_compaction_request,
    [conversation_protocol.context_compact_complete] = function(body) handle_compaction_terminal(body, "context_compaction_completed") end,
    [conversation_protocol.context_compact_failed] = function(body) handle_compaction_terminal(body, "context_compaction_failed") end,
  }

  local function receive_msg(entry, before_attachment)
    local decoded = decode_event(entry)
    if not decoded then return end
    local body = decoded.body

    local lane, control = classify(entry, decoded)
    local attempt, observation_error
    if not entry.historical or import_opening then
      attempt, observation_error = media:observe(lane, body, decoded.from)
    end
    if entry.historical then
      -- Imported controls and requests never enter any live handler. The
      -- original bus already contains the facts.
      if import_opening and entry.target == nil
          and (decoded.from == "conversation-manager" or not images.has_acceptance(body)) then
        if imported_fact(entry, body) then handle_recorded(body, lane, true) end
        if body.kind == conversation_protocol.fact_rejected.kind then media:reject(lane, body) end
      end
      return
    end
    if control == session_protocol.session_end.kind then
      if replay.same_session(active_session, body) then
        active_session = nil
        import_opening = nil
        reset(nil)
      end
      return
    end
    if control == session_protocol.session_start.kind then
      if import_opening and body.resume_id == import_opening then
        session_id = body.session_id
      else
        reset(body.session_id)
      end
      import_opening = nil
      active_session = body
      return
    end
    if control == session_protocol.resume_ended.kind then
      if active_session and replay.retires_opening(active_session, body) then fail_abandoned_compactions() end
      return
    end
    local fold = catch_up_handler(body.kind)
    if fold then fold(body, decoded.from, lane); return end
    if body.kind == conversation_protocol.tool_settlement_pending.kind then
      if options.settlement_ingress then
        local fact = options.settlement_ingress.take(entry, decoded.from, body)
        if fact then
          if before_attachment then
            -- This can only acknowledge an exactly matching original live
            -- ingress slot; an imported or copied row cannot own it.
            reject(fact, { code = "tool_settlement_opening_unavailable" })
          else
            append_fact(fact)
          end
        end
      end
      return
    end
    if body.kind == conversation_protocol.inspector_request_pending.kind then
      if options.inspector_transport and not before_attachment then
        local request, opening = options.inspector_transport.take_request(entry, decoded, active_session)
        if request then handle_tool_result(request, opening) end
      end
      return
    end
    if before_attachment then return end
    local handle_conversation = conversation_handler(body.kind)
    if body.kind == conversation_protocol.fact_append.kind then handle_append(body, attempt, observation_error); return end
    if handle_conversation then
      handle_conversation(body)
      return
    end
    local handle_provider = provider_handler(body.kind)
    if handle_provider then handle_provider(body); return end
  end

  return {
    name = "conversation-manager",
    read_imported = options.read_imported == true,
    receive_msg = receive_msg,
    send_msg = function(_) end,
    _internals = {
      get = function(id) return reader:conversation(id) end,
      active_conversation_id = function() return active_conversation_id end,
      active_invocations = function() return domain.copy(active_invocations) end,
      reader = function() return reader end,
      session_id = function() return session_id end,
    },
  }
end

return M
