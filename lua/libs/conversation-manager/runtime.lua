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

local compact_advice = "The conversation is too large to send. Try /compact or start a new session."
-- Retrying compaction cannot shrink its own request metadata.
local compaction_too_large = "The conversation is too large to compact. Start a new session to continue."
local rewind_too_large = "This rewind is too large to apply. Try an earlier prompt or start a new session."
local full_query_too_large = "The full conversation query reply is too large to send."

local function admission_failure(err, message)
  if err.code == "frame_too_large" then
    return { code = "conversation_context_too_large", message = message }
  end
  error(err.message, 0)
end

local function nonempty(value)
  return type(value) == "string" and value ~= ""
end

local function projection_delta(event, change, is_replay, session_id)
  return conversation_protocol.projection_delta {
    session_id = is_replay and session_id or nil,
    conversation_id = event.conversation_id,
    sequence = event.sequence,
    replay = is_replay,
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

local function project_recorded(event, conversation, is_replay, session_id, send)
  if is_replay and event.kind ~= "context_compaction_requested" then
    send(projection_delta(event, projection.wire_change(conversation, event), true, session_id))
  end
  if event.kind == "active_selected" then
    send(conversation_protocol.active_changed {
      session_id = session_id,
      conversation_id = event.conversation_id,
      sequence = event.sequence,
      replay = is_replay or nil,
    })
  end
end

local function encode_event(json, ts, body)
  return json.encode { type = "event", from = "conversation-manager", ts = ts, body = body }
end

local function decode_event(entry)
  if type(entry.payload) ~= "string" or entry.payload == "" then return end
  local ok, decoded = pcall(json_decode.owned, entry.payload)
  if ok and type(decoded) == "table" and type(decoded.body) == "table" then return decoded end
end

-- A disposable fold of a fresh cooperative opening, not an actor. The caller
-- supplies exact recorder Steps, an emission timestamp source and a pure
-- admission sink. The sink sees the input occurrence that caused each output.
function M.prepare_cooperative_step(store, now, admit)
  local classify = evidence.reader()
  local media = images.new(function(id) return store:owned(id) end)
  local opening
  return function(entry)
    local decoded = decode_event(entry)
    if not decoded or entry.historical then return end
    local body = decoded.body
    local historical, lane, control = classify(entry, decoded)
    media:observe(lane, body, decoded.from)
    if not historical then
      if control == session_protocol.session_start.kind then
        store:reset()
        media:reset()
        opening = body.from_resume and body or nil
      elseif control == session_protocol.session_end.kind and replay.same_session(opening, body)
          or (control == session_protocol.transition_failed.kind or control == session_protocol.resume_ended.kind)
            and replay.retires_opening(opening, body) then
        opening = nil
      end
      return
    end
    if not opening then return end
    if body.kind == conversation_protocol.fact_recorded.kind and recorded_authority(body, decoded.from) then
      local event, conversation = fold_recorded(store, media, body, lane)
      if event then
        project_recorded(event, conversation, true, opening.session_id, function(projected)
          admit(entry, encode_event(nefor.json, now(), projected))
        end)
      end
    elseif body.kind == conversation_protocol.fact_rejected.kind and decoded.from == "conversation-manager" then
      media:reject(lane, body)
    end
  end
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
      local ok, decoded = pcall(json_decode.owned, entry.payload)
      local body = ok and type(decoded) == "table" and decoded.body
      if (entry.target == nil or entry.target == json_null) and type(body) == "table" then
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
          error(string.format("conversation fact rejected at line %d: %s", index + 1, err.code), 0)
        end
      end
    end
  end
end

function M.build(options)
  options = options or {}
  local json = options.json or nefor.json
  local now = options.now or function() return nefor.engine.now() end
  local emit = options.emit or function(payload) nefor.engine.send(payload) end
  local try_emit = options.try_emit or (options.emit and function(payload)
    emit(payload)
    return true
  end) or function(payload) return nefor.engine.try_send(payload) end
  local check_frame = options.check_frame
    or function(payload) return nefor.engine.check_frame(payload) end
  local classify = evidence.reader()
  local historical = false
  local replay_active = options.replay_active or function() return historical end

  local service = options.service or service_lib.new()
  local store = service:writer()
  local media = images.new(function(id) return store:owned(id) end)
  local reader = service:reader()
  local session_id = nil
  local active_session
  local receipts = options.replay_receipts
  local receipt_opening
  local usage_resume = options.resume_id and { kind = "pending" }
  -- A seeded cold opening may adopt the already-folded prefix. A
  -- cooperative cold opening instead folds its framed replay.
  local import_opening = options.read_imported and options.resume_id
  local active_conversation_id = nil
  local active_invocations = {}
  local usage_owners = {}
  local usage_queries = {}
  local usage_subscriptions = {}

  local function encode(body)
    return encode_event(json, now(), body)
  end

  local function send(body) emit(encode(body)) end

  local function send_query_reply(reply, oversized_message)
    local sent, err = try_emit(encode(reply))
    if sent then return end
    local failure = admission_failure(err, oversized_message)
    send(conversation_protocol.query_rejected {
      request_id = reply.request_id,
      conversation_id = reply.conversation_id,
      code = failure.code,
      message = failure.message,
    })
  end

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
    usage_queries = {}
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
      if event.kind == "context_compaction_requested" then
        local sent, err = try_emit(encode(delta))
        if not sent then return admission_failure(err, compaction_too_large) end
      else
        send(delta)
      end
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
    local publication_error = publish_recorded(event, duplicate, conversation, previous_tool_call_id, attempt)
    if publication_error then
      -- The request was recorded, but the provider never received its input.
      -- Record its terminal so both manual and MAG compaction waiters settle.
      local settled = append_fact({ kind = "context_compaction_failed",
        event_id = "compaction:" .. event.request_id .. ":failed",
        conversation_id = event.conversation_id, request_id = event.request_id,
        epoch_id = event.epoch_id, history_id = domain.copy(event.history_id),
        provider = event.provider, model = event.model, error = publication_error,
      })
      assert(settled, "failed to record compaction admission failure")
    end
    return conversation, duplicate, event, nil, publication_error
  end

  local function accept_tool_settlement(fact)
    local frames
    local function prepare(candidate, event, duplicate)
      frames = { encode(recorded_fact(event, duplicate)) }
      local replay_frame
      if not duplicate then
        local change = projection.wire_change(candidate, event)
        frames[2] = encode(projection_delta(event, change))
        replay_frame = encode(projection_delta(event, change, true, session_id))
      end
      local function admit(frame)
        local ok, err = check_frame(frame)
        if ok then return true end
        return nil, { code = err and err.code == "frame_too_large" and "tool_settlement_frame_too_large"
          or "tool_settlement_frame_rejected" }
      end
      for _, frame in ipairs(frames) do
        local ok, err = admit(frame)
        if not ok then return nil, err end
      end
      if replay_frame then return admit(replay_frame) end
      return true
    end
    local conversation, e = store:append_tool_settlement(fact, function(...)
      local ok, admitted, failure = pcall(prepare, ...)
      if not ok then
        if nefor.log and nefor.log.error then
          nefor.log.error("tool settlement publication preflight failed", { error = tostring(admitted) })
        end
        return nil, { code = "tool_settlement_preparation_failed" }
      end
      return admitted, failure
    end)
    if not conversation then reject(fact, e); return end
    for _, frame in ipairs(frames) do emit(frame) end
  end

  local function handle_append(body, attempt, observation_error)
    if replay_active() then return end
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

  local function handle_recorded(body, lane, imported, occurrence)
    local function apply(publish)
      local event, conversation, err = fold_recorded(store, media, body, lane)
      if err and not imported then diagnose(body.event, err) end
      if not event then return end
      if event.kind == "active_selected" then active_conversation_id = event.conversation_id end
      if not imported then project_recorded(event, conversation, replay_active(), session_id, publish) end
    end
    if receipt_opening and replay_active() and not imported then
      receipts.project(receipt_opening, occurrence, apply, function(ts, receipt_body) return encode_event(json, ts, receipt_body) end)
    else
      apply(send)
    end
  end

  local function handle_get(body)
    if replay_active() then return end
    local valid = nonempty(body.request_id) and nonempty(body.conversation_id)
    if not valid then
      send(conversation_protocol.query_rejected {
        request_id = body.request_id,
        code = "invalid_get_request",
      })
      return
    end
    local conversation = reader:conversation(body.conversation_id)
    send_query_reply(conversation_protocol.snapshot {
      request_id = body.request_id,
      conversation_id = body.conversation_id,
      found = conversation ~= nil,
      projection = conversation,
    }, full_query_too_large)
  end

  local function handle_list(body)
    if replay_active() then return end
    if not nonempty(body.request_id) then
      send(conversation_protocol.query_rejected {
        request_id = body.request_id,
        code = "invalid_list_request",
      })
      return
    end
    send_query_reply(conversation_protocol.list {
      request_id = body.request_id,
      conversations = (function()
        local out = {}
        for _, conversation in ipairs(reader:list()) do out[#out + 1] = conversation end
        return out
      end)(),
    }, full_query_too_large)
  end

  local function handle_tool_result(body, private_opening)
    if replay_active() then return end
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
    if private_opening then options.inspector_transport.publish_reply(reply, private_opening); return end
    local sent, err = try_emit(encode(reply))
    if sent then return end
    if err.code ~= "frame_too_large" or reply.text == nil then error(err.message, 0) end
    reply.text, reply.full_tool_output_unavailable = nil, nil
    reply.error = { code = "tool_result_reply_too_large" }
    send(reply)
  end

  local function handle_context(body)
    if replay_active() then return end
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
    send_query_reply(conversation_protocol.context_snapshot {
      request_id = body.request_id,
      conversation_id = conversation_id,
      found = context ~= nil,
      context = context,
      last_generation = last_generation,
    }, body.view == "history" and compaction_too_large or compact_advice)
  end

  local function handle_rewind_request(body)
    if replay_active() then return end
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
    local function acknowledgement(event, duplicate)
      return conversation_protocol.rewind_committed { request_id = body.request_id,
        conversation_id = body.conversation_id, sequence = event.sequence, duplicate = duplicate }
    end

    local current = store:owned(body.conversation_id)
    local target = current and current.message_by_id[body.message_id]
    local frames
    local conversation, e, duplicate, event = store:append_rewind({
      event_id = "rewind:" .. body.request_id,
      conversation_id = body.conversation_id,
      kind = "rewind_committed",
      request_id = body.request_id,
      target_history_id = target and domain.copy(target.history_id),
      expected_head = domain.copy(body.expected_head),
    }, function(candidate, recorded)
      local change = projection.wire_change(candidate, recorded)
      frames = {
        encode(recorded_fact(recorded, false)),
        encode(projection_delta(recorded, change)),
        encode(acknowledgement(recorded, false)),
      }
      for _, frame in ipairs(frames) do
        local admitted, err = check_frame(frame)
        if not admitted then return nil, admission_failure(err, rewind_too_large) end
      end
      -- Restart regenerates the marker with extra replay fields and
      -- a fresh, same-width engine timestamp. The replay frame must fit too.
      local admitted, err = check_frame(encode(projection_delta(recorded, change, true, session_id)))
      if not admitted then return nil, admission_failure(err, rewind_too_large) end
      return true
    end)
    if not conversation then
      send(conversation_protocol.rewind_rejected { request_id = body.request_id,
        conversation_id = body.conversation_id, code = e.code,
        context = domain.copy(e.context), message = e.message })
      return
    end
    if duplicate then
      send(recorded_fact(event, true))
      send(acknowledgement(event, true))
    else
      for _, frame in ipairs(frames) do emit(frame) end
    end
  end

  local function handle_compaction_request(body)
    if replay_active() then return nil, { code = "replay_active" } end
    if not nonempty(body.request_id) or not nonempty(body.conversation_id) or not nonempty(body.provider) then
      send(conversation_protocol.query_rejected { request_id = body.request_id, code = "invalid_compaction_request" })
      return nil, { code = "invalid_compaction_request" }
    end
    local conversation = store:owned(body.conversation_id)
    if not conversation then
      reject({ event_id = "compaction:" .. body.request_id .. ":requested", conversation_id = body.conversation_id },
        { code = "conversation_not_found", context = { request_id = body.request_id } })
      send(conversation_protocol.context_compact_rejected { request_id = body.request_id,
        conversation_id = body.conversation_id, code = "conversation_not_found" })
      return nil, { code = "conversation_not_found" }
    end
    local accepted, duplicate, event, failure, publication_error = append_fact({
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
    if publication_error then return nil, publication_error end
    if accepted then
      send(conversation_protocol.context_compact_accepted { request_id = body.request_id,
        conversation_id = body.conversation_id, sequence = event.sequence, duplicate = duplicate })
      return { kind = "Accepted", request_id = body.request_id }
    end
    send(conversation_protocol.context_compact_rejected { request_id = body.request_id,
      conversation_id = body.conversation_id, code = failure.code, context = domain.copy(failure.context) })
    return nil, failure
  end

  local function handle_compaction_terminal(body, kind)
    if replay_active() then return end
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
        append_fact({ kind = "context_compaction_failed",
          event_id = "compaction:" .. body.request_id .. ":failed",
          conversation_id = body.conversation_id, request_id = body.request_id,
          epoch_id = op.epoch_id, history_id = domain.copy(op.history_id),
          provider = op.provider, model = op.model,
          error = { code = "compaction_commit_rejected", message = failure.code,
            context = domain.copy(failure.context) },
        })
      end
    end
  end

  local function handle_notice(body, kind)
    if replay_active() then return nil, { code = "replay_active" } end
    local conversation_id = body.conversation_id
    if not conversation_id and body.notice_id then
      for _, candidate in ipairs(store:list_owned()) do
        if candidate.notice_by_id[body.notice_id] then conversation_id = candidate.id; break end
      end
    end
    local c = store:owned(conversation_id)
    if not c then
      send(conversation_protocol.context_notice_rejected { command_id = body.command_id, request_id = body.request_id,
        notice_id = body.notice_id, conversation_id = conversation_id, code = "conversation_not_found" })
      return nil, { code = "conversation_not_found" }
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
        notice_id = fact.notice_id, conversation_id = body.conversation_id, code = e.code })
      return nil, e
    end
    publish_recorded(event, duplicate, after)
    local receipt = { kind = "Accepted", notice_id = fact.notice_id, message_id = fact.message_id,
      epoch_id = fact.epoch_id, watermark = event.sequence }
    send(conversation_protocol.context_notice_accepted { command_id = body.command_id, request_id = body.request_id,
      conversation_id = conversation_id, expected_watermark = body.expected_watermark, operation = kind, receipt = receipt, duplicate = duplicate })
    return receipt
  end

  local function handle_compaction_cancel(body)
    if replay_active() then return nil, { code = "replay_active" } end
    local c = store:owned(body.conversation_id)
    local op = c and c.compaction_by_id[body.request_id]
    if not op or op.status ~= "pending" then
      send(conversation_protocol.context_compact_rejected { request_id = body.request_id,
        conversation_id = body.conversation_id, code = "compaction_request_not_pending" })
      return nil, { code = "compaction_request_not_pending" }
    end
    local after, duplicate, event = append_fact({
      kind = "context_compaction_failed", event_id = "compaction:" .. body.request_id .. ":failed",
      conversation_id = body.conversation_id, request_id = body.request_id,
      epoch_id = op.epoch_id, history_id = domain.copy(op.history_id), provider = op.provider, model = op.model,
      error = { code = "compaction_interrupted", message = body.reason or "Compaction interrupted" },
    })
    if not after then
      send(conversation_protocol.context_compact_rejected { request_id = body.request_id,
        conversation_id = body.conversation_id, code = "compaction_rejected" })
      return nil, { code = "compaction_rejected" }
    end
    send(conversation_protocol.context_compact_cancelled { conversation_id = body.conversation_id,
      request_id = body.request_id, sequence = event.sequence, duplicate = duplicate })
    return { kind = "Accepted", request_id = body.request_id }
  end

  local function handle_active_set(body)
    if replay_active() then return end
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
    if replay_active() then return end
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
    for _, op in ipairs(conversation.compactions) do
      if op.status == "pending" then
        provider_rejection("invoke", body, "compaction_pending", { request_id = op.request_id })
        return
      end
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
    if replay_active() then return end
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
    if replay_active() then return end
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

  local function usage_id(value)
    return type(value) == "string" and #value <= 256
      and value:match("^[%w_.-]+/[%w_.-]+$") ~= nil
  end

  local function usage_ids(value)
    if type(value) ~= "table" then return nil end
    local out, seen = {}, {}
    for _, id in ipairs(value) do
      if not usage_id(id) or seen[id] then return nil end
      seen[id] = true
      out[#out + 1] = id
    end
    return out
  end

  local function ids_for_owner(ids, owner)
    local out = {}
    for _, id in ipairs(ids) do
      if usage_owners[id] == owner then out[#out + 1] = id end
    end
    return out
  end

  local function route_usage(message, correlation_id, requester, ids)
    -- Forwarding a subscription also asks the provider to refresh its usage.
    if usage_resume and message == conversation_protocol.usage_subscribe_forwarded then return end
    local by_owner = {}
    for _, id in ipairs(ids) do
      local owner = usage_owners[id]
      if owner then
        by_owner[owner] = by_owner[owner] or {}
        by_owner[owner][#by_owner[owner] + 1] = id
      end
    end
    local owners = {}
    for owner in pairs(by_owner) do owners[#owners + 1] = owner end
    table.sort(owners)
    for _, owner in ipairs(owners) do
      local owned = by_owner[owner]
      table.sort(owned)
      send(message {
        request_id = message == conversation_protocol.usage_query_forwarded and correlation_id or nil,
        subscription_id = message == conversation_protocol.usage_subscribe_forwarded and correlation_id or nil,
        requester = requester,
        owner = owner,
        usage_ids = owned,
      })
    end
    return by_owner
  end

  local function handle_usage_expose(body, owner)
    if replay_active() or owner == "conversation-manager" then return end
    local ids = usage_ids(body.usage_ids)
    if not nonempty(owner) or not ids or #ids == 0 then
      send(conversation_protocol.usage_exposure_rejected { owner = owner,
        code = "invalid_usage_exposure" })
      return
    end
    for _, id in ipairs(ids) do
      if id:sub(1, #owner + 1) ~= owner .. "/" then
        send(conversation_protocol.usage_exposure_rejected { owner = owner,
          usage_id = id, code = "usage_id_namespace_mismatch" })
        return
      end
      local existing = usage_owners[id]
      if existing and existing ~= owner then
        send(conversation_protocol.usage_exposure_rejected { owner = owner,
          usage_id = id, existing_owner = existing, code = "usage_id_collision" })
        return
      end
    end
    table.sort(ids)
    local newly_exposed = {}
    for _, id in ipairs(ids) do
      if not usage_owners[id] then newly_exposed[#newly_exposed + 1] = id end
      usage_owners[id] = owner
    end
    send(conversation_protocol.usage_exposed { owner = owner, usage_ids = ids })
    if #newly_exposed > 0 then
      local subscription_ids = {}
      for subscription_id in pairs(usage_subscriptions) do
        subscription_ids[#subscription_ids + 1] = subscription_id
      end
      table.sort(subscription_ids)
      for _, subscription_id in ipairs(subscription_ids) do
        local subscription = usage_subscriptions[subscription_id]
        local late = ids_for_owner(newly_exposed, owner)
        local requested = {}
        for _, id in ipairs(late) do
          if subscription.usage_ids[id] then requested[#requested + 1] = id end
        end
        if #requested > 0 then
          route_usage(conversation_protocol.usage_subscribe_forwarded, subscription_id, subscription.requester, requested)
        end
      end
    end
  end

  local function requested_by_owner(ids)
    local out = {}
    for _, id in ipairs(ids) do
      local owner = usage_owners[id]
      if owner then
        out[owner] = out[owner] or {}
        out[owner][id] = true
      end
    end
    return out
  end

  local function handle_usage_query(body, requester)
    if replay_active() or requester == "conversation-manager"
        or body.kind ~= conversation_protocol.usage_query.kind then return end
    if nonempty(body.request_id) and usage_queries[body.request_id] then
      send(conversation_protocol.usage_query_rejected { request_id = body.request_id,
        code = "usage_request_id_conflict" })
      return
    end
    local ids = usage_ids(body.usage_ids)
    if not nonempty(body.request_id) or not nonempty(requester) or not ids or #ids == 0 then
      send(conversation_protocol.usage_query_rejected { request_id = body.request_id,
        code = "invalid_usage_query" })
      return
    end
    table.sort(ids)
    local exposed = {}
    for _, id in ipairs(ids) do if usage_owners[id] then exposed[#exposed + 1] = id end end
    if #exposed < #ids then
      local missing = {}
      for _, id in ipairs(ids) do if not usage_owners[id] then missing[#missing + 1] = id end end
      send(conversation_protocol.usage_query_unavailable { request_id = body.request_id,
        requester = requester, usage_ids = missing, reason = "usage_id_not_exposed" })
    end
    if #exposed == 0 then return end
    route_usage(conversation_protocol.usage_query_forwarded, body.request_id, requester, exposed)
    usage_queries[body.request_id] = {
      requester = requester,
      requested = requested_by_owner(exposed),
    }
  end

  local function handle_usage_subscribe(body, requester)
    if replay_active() or requester == "conversation-manager"
        or body.kind ~= conversation_protocol.usage_subscribe.kind then return end
    local existing = nonempty(body.subscription_id)
      and usage_subscriptions[body.subscription_id] or nil
    if existing and existing.requester ~= requester then
      send(conversation_protocol.usage_subscription_rejected {
        subscription_id = body.subscription_id, code = "usage_subscription_id_conflict" })
      return
    end
    local ids = usage_ids(body.usage_ids)
    if not nonempty(body.subscription_id) or not nonempty(requester) or not ids or #ids == 0 then
      send(conversation_protocol.usage_subscription_rejected {
        subscription_id = body.subscription_id, code = "invalid_usage_subscription" })
      return
    end
    table.sort(ids)
    local wanted = {}
    if existing then
      for id in pairs(existing.usage_ids) do wanted[id] = true end
    end
    for _, id in ipairs(ids) do wanted[id] = true end
    usage_subscriptions[body.subscription_id] = { requester = requester, usage_ids = wanted }
    route_usage(conversation_protocol.usage_subscribe_forwarded, body.subscription_id, requester, ids)
  end

  local valid_usage_kinds = { subscription = true, monetary = true, free = true, unknown = true }

  local function published_values(body, owner)
    local values = type(body.values) == "table" and body.values or nil
    if not values then return nil end
    local out, seen = {}, {}
    for _, value in ipairs(values) do
      if type(value) ~= "table" or not usage_id(value.usage_id)
          or seen[value.usage_id] or usage_owners[value.usage_id] ~= owner
          or type(value.usage) ~= "table"
          or not valid_usage_kinds[value.usage.kind] then return nil end
      seen[value.usage_id] = true
      if value.usage.kind == "monetary"
          and (type(value.usage.amount) ~= "string"
            or not value.usage.amount:match("^%d+%.?%d*$")
            or type(value.usage.currency) ~= "string") then return nil end
      out[#out + 1] = domain.copy(value)
    end
    table.sort(out, function(a, b) return a.usage_id < b.usage_id end)
    return out
  end

  local function handle_usage_snapshot(body, owner)
    if replay_active() or owner == "conversation-manager" then return end
    local query = nonempty(body.request_id) and usage_queries[body.request_id] or nil
    local requested = query and query.requested[owner] or nil
    local values = requested and published_values(body, owner) or nil
    if not values then
      send(conversation_protocol.usage_publish_rejected { request_id = body.request_id,
        owner = owner, code = "usage_snapshot_mismatch" })
      return
    end
    local seen = {}
    for _, value in ipairs(values or {}) do
      if not requested[value.usage_id] or seen[value.usage_id] then
        send(conversation_protocol.usage_publish_rejected { request_id = body.request_id,
          owner = owner, code = "usage_snapshot_id_mismatch" })
        return
      end
      seen[value.usage_id] = true
    end
    for id in pairs(requested or {}) do
      if not seen[id] then
        send(conversation_protocol.usage_publish_rejected { request_id = body.request_id,
          owner = owner, code = "incomplete_usage_snapshot" })
        return
      end
    end
    query.requested[owner] = nil
    send(conversation_protocol.usage_snapshot { request_id = body.request_id,
      requester = query.requester, values = values })
    if next(query.requested) == nil then usage_queries[body.request_id] = nil end
  end

  local function handle_usage_update(body, owner)
    if replay_active() or owner == "conversation-manager" then return end
    local subscription = nonempty(body.subscription_id)
      and usage_subscriptions[body.subscription_id] or nil
    local values = subscription and published_values(body, owner) or nil
    if not values then
      send(conversation_protocol.usage_publish_rejected {
        subscription_id = body.subscription_id, owner = owner,
        code = "usage_update_mismatch" })
      return
    end
    if #values == 0 then
      send(conversation_protocol.usage_publish_rejected {
        subscription_id = body.subscription_id, owner = owner,
        code = "empty_usage_update" })
      return
    end
    for _, value in ipairs(values) do
      if not subscription.usage_ids[value.usage_id] then
        send(conversation_protocol.usage_publish_rejected {
          subscription_id = body.subscription_id, owner = owner,
          code = "usage_update_not_subscribed", usage_id = value.usage_id })
        return
      end
    end
    send(conversation_protocol.usage_update { subscription_id = body.subscription_id,
      requester = subscription.requester, values = values })
  end

  local provider_handler = require("nefor.message_type").receiver {
    [provider_protocol.invoke_requested] = handle_provider_invoke,
    [provider_protocol.cancel_requested] = handle_provider_cancel,
    [provider_protocol.event_reported] = handle_provider_event,
  }

  local catch_up_handler = require("nefor.message_type").receiver {
    [conversation_protocol.fact_recorded] = function(body, from, lane, occurrence)
      if recorded_authority(body, from) then handle_recorded(body, lane, nil, occurrence) end
    end,
    [conversation_protocol.fact_rejected] = function(body, from, lane)
      if from ~= "conversation-manager" then return end
      local err = media:reject(lane, body)
      if err then diagnose(body, err) end
    end,
    [conversation_protocol.usage_expose] = handle_usage_expose,
  }

  local conversation_handler = require("nefor.message_type").receiver {
    [conversation_protocol.get_request] = handle_get,
    [conversation_protocol.list_request] = handle_list,
    [conversation_protocol.context_request] = handle_context,
    [conversation_protocol.tool_result_request] = function(body)
      -- Stock lookup requests arrive through the private transport above.
      -- A raw legacy Lua request on its bus must not create another copy.
      if not options.private_tool_result_lookup_only then handle_tool_result(body) end
    end,
    [conversation_protocol.active_set] = handle_active_set,
    [conversation_protocol.rewind_request] = handle_rewind_request,
    [conversation_protocol.context_notice_append] = function(body) handle_notice(body, "context_notice_appended") end,
    [conversation_protocol.context_notice_bind] = function(body) handle_notice(body, "context_notice_included") end,
    [conversation_protocol.context_notice_acknowledge] = function(body) handle_notice(body, "context_notice_delivered") end,
    [conversation_protocol.context_compact_cancel] = handle_compaction_cancel,
    [conversation_protocol.context_compact_recover] = handle_compaction_cancel,
    [conversation_protocol.context_compact_request] = handle_compaction_request,
    [conversation_protocol.context_compact_complete] = function(body) handle_compaction_terminal(body, "context_compaction_completed") end,
    [conversation_protocol.context_compact_failed] = function(body) handle_compaction_terminal(body, "context_compaction_failed") end,
    [conversation_protocol.usage_query] = handle_usage_query,
    [conversation_protocol.usage_subscribe] = handle_usage_subscribe,
    [conversation_protocol.usage_snapshot_reported] = handle_usage_snapshot,
    [conversation_protocol.usage_update_reported] = handle_usage_update,
  }

  local function refresh_usage_subscriptions()
    local subscription_ids = {}
    for subscription_id in pairs(usage_subscriptions) do
      subscription_ids[#subscription_ids + 1] = subscription_id
    end
    table.sort(subscription_ids)
    for _, subscription_id in ipairs(subscription_ids) do
      local subscription = usage_subscriptions[subscription_id]
      local ids = {}
      for id in pairs(subscription.usage_ids) do ids[#ids + 1] = id end
      route_usage(conversation_protocol.usage_subscribe_forwarded, subscription_id, subscription.requester, ids)
    end
  end

  local function receive_msg(entry, before_attachment, occurrence)
    local decoded = decode_event(entry)
    if not decoded then return end
    local body = decoded.body

    local is_history, lane, control = classify(entry, decoded)
    local attempt, observation_error
    if not entry.historical or import_opening then
      attempt, observation_error = media:observe(lane, body, decoded.from)
    end
    if entry.historical then
      -- Imported controls and requests never enter the legacy chunk reader
      -- or any live handler. The original bus already contains the facts.
      if import_opening and entry.target == nil
          and (decoded.from == "conversation-manager" or not images.has_acceptance(body)) then
        if imported_fact(entry, body) then handle_recorded(body, lane, true) end
        if body.kind == conversation_protocol.fact_rejected.kind then media:reject(lane, body) end
      end
      return
    end
    historical = is_history
    if control == session_protocol.session_end.kind then
      if not replay_active() and replay.same_session(active_session, body) then
        active_session = nil
        receipt_opening = nil
        if usage_resume then usage_resume = { kind = "blocked" } end
        import_opening = nil
        reset(nil)
      end
      return
    end
    if control == session_protocol.session_start.kind then
      if historical or replay_active() then return end
      if import_opening and body.resume_id == import_opening then
        session_id = body.session_id
      else
        reset(body.session_id)
      end
      import_opening = nil
      active_session = body
      receipt_opening = receipts and receipts.opening(occurrence)
      usage_resume = body.resume_id and { kind = "pending", opening = body }
      if not usage_resume then refresh_usage_subscriptions() end
      return
    end
    if control == session_protocol.transition_failed.kind or control == session_protocol.resume_ended.kind then
      if replay_active() or not usage_resume or usage_resume.kind ~= "pending" or not replay.retires_opening(usage_resume.opening, body) then
        return
      end
      local completed = receipt_opening
      receipt_opening = nil
      if completed then receipts.finish(completed) end
      if control == session_protocol.transition_failed.kind then
        -- Retire the failed opening ID without allowing automatic requests again.
        usage_resume = { kind = "blocked" }
      else
        usage_resume = nil
        refresh_usage_subscriptions()
      end
      return
    end
    local fold = catch_up_handler(body.kind)
    if fold then fold(body, decoded.from, lane, occurrence); return end
    if body.kind == conversation_protocol.tool_settlement_pending.kind then
      if options.settlement_ingress then
        local fact = options.settlement_ingress.take(entry, decoded.from, body)
        if fact then
          if before_attachment or historical or replay_active() then
            -- This can only acknowledge an exactly matching original live
            -- ingress slot; an imported or copied row cannot own it.
            reject(fact, { code = "tool_settlement_opening_unavailable" })
          else
            accept_tool_settlement(fact)
          end
        end
      end
      return
    end
    if body.kind == conversation_protocol.inspector_request_pending.kind then
      if options.inspector_transport and not before_attachment and not historical and not replay_active() then
        local request, opening = options.inspector_transport.take_request(entry, decoded, active_session)
        if request then handle_tool_result(request, opening) end
      end
      return
    end
    if before_attachment then return end
    local handle_conversation = conversation_handler(body.kind)
    if body.kind == conversation_protocol.fact_append.kind then handle_append(body, attempt, observation_error); return end
    if handle_conversation then
      handle_conversation(body, decoded.from)
      return
    end
    local handle_provider = provider_handler(body.kind)
    if handle_provider then handle_provider(body); return end
  end

  return {
    compaction = {
      read = function(args) return reader:read(args) end,
      append_notice = function(args) return handle_notice(args, "context_notice_appended") end,
      bind_notice = function(args) return handle_notice(args, "context_notice_included") end,
      acknowledge_notice = function(args) return handle_notice(args, "context_notice_delivered") end,
      request_compaction = handle_compaction_request,
      cancel_compaction = handle_compaction_cancel,
    },
    name = "conversation-manager",
    read_imported = options.read_imported == true,
    read_fold_index = receipts ~= nil,
    receive_msg = receive_msg,
    send_msg = function(_) end,
    _internals = {
      get = function(id) return reader:conversation(id) end,
      list = function() return reader:list() end,
      active_conversation_id = function() return active_conversation_id end,
      stats = function() return store:stats() end,
      active_invocations = function() return domain.copy(active_invocations) end,
      reader = function() return reader end,
      session_id = function() return session_id end,
      reset = reset,
    },
  }
end

return M
