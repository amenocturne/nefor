local scenario = ...
local runtime = require("libs.conversation-manager.runtime")
local json = nefor.json

-- Distinct one-pixel PNGs with identical filename and media-type metadata.
local png_a = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGNgAAAAAgABSK+kcQAAAABJRU5ErkJggg=="
local png_b = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGP4DwABAQEAsTj2FAAAAABJRU5ErkJggg=="

local function envelope(body, from, envelope_type)
  return { origin = "step", payload = json.encode({ type = envelope_type or "event", from = from, body = body }) }
end

local function control(kind, producer, resume_id)
  return { kind = "sessions." .. kind, session_id = "session", producer_id = producer, resume_id = resume_id,
    from_resume = kind == "session_start" and resume_id ~= nil or nil }
end

local function engine(prefix, resume_id, lead)
  local rows, emitted = {}, {}
  local service = require("libs.conversation-manager.service").new()
  local actor = runtime.build {
    service = service, read_imported = resume_id ~= nil, resume_id = resume_id, now = function() return "t" end,
    emit = function(payload)
      emitted[#emitted + 1] = json.decode(payload).body
      rows[#rows + 1] = { origin = "step", payload = payload }
    end,
  }
  local function receive(row)
    local first = #rows + 1
    rows[first] = row
    while first <= #rows do
      actor.receive_msg(rows[first])
      if lead then lead.receive_msg(rows[first]) end
      first = first + 1
    end
  end
  for _, row in ipairs(prefix or {}) do
    local saved = { origin = row.origin, payload = row.payload, target = row.target, historical = true }
    actor.receive_msg(saved)
    if lead then lead.receive_msg(saved) end
  end
  assert(#rows == 0, "saved rows must not publish or act as live controls")
  assert(actor._internals.session_id() == nil, "saved start established a live session")
  local function send(body, from)
    local next_reply = #emitted + 1
    receive(envelope(body, from or "mag"))
    return emitted[next_reply]
  end
  local function append(kind, id, fields)
    local fact = fields or {}
    fact.kind, fact.event_id, fact.conversation_id = kind, id, "conversation"
    if kind ~= "created" then fact.turn_id, fact.run_id = "turn", "run" end
    return assert(send { kind = "conversation.fact.append", fact = fact })
  end
  local function recorded(kind, id, fields)
    local body = append(kind, id, fields)
    assert(body.kind == "conversation.fact.recorded", id .. ": " .. tostring(body.code or body.kind))
    return body
  end
  local function result(call)
    local conversation = assert(service:writer():owned("conversation"))
    return conversation.exchange_by_id[call].result
  end
  local function image(call)
    local value = result(call)
    return value and value.data
  end
  local function watermark() return service:reader():watermark("conversation") end
  return { send = send, receive = receive, append = append, recorded = recorded, image = image,
    result = result, watermark = watermark, rows = rows, emitted = emitted }
end

local function dispatch(e, call, local_id)
  e.send({ kind = "basic-tools.tool.invoke", name = "read_image", id = local_id, caller_id = "outer:" .. local_id,
    invocation = { capability_id = "outer:" .. local_id, conversation_id = "conversation",
      turn_id = "turn", run_id = "run", tool_call_id = call } }, "tool-gate")
  e.send({ kind = "action.request", operation = "read_image", image_reference = true, id = local_id,
    executor = "actions", tool_source = { name = "basic-tools", id = local_id } }, "basic-tools")
end

local function output(local_id, token, data)
  return { kind = "action.result", id = local_id, caller = "basic-tools", image_occurrence = token,
    output = { type = "media", media_type = "image/png", filename = "same.png", data = data } }
end

local function settle(e, local_id, token, data)
  e.send(output(local_id, token, data), "actions")
  local reference = { type = "media", media_type = "image/png", filename = "same.png", occurrence = token }
  e.send({ kind = "tool.result", name = "read_image", id = local_id, output = reference }, "basic-tools")
  e.send({ kind = "tool.result", name = "read_image", id = "outer:" .. local_id, output = reference }, "tool-gate")
  return reference
end

local function finish(e, call, reference, data)
  e.recorded("message_started", "result:" .. call, { message_id = "result:" .. call, role = "tool", tool_call_id = call })
  local receipt = e.recorded("tool_result_recorded", "image:" .. call, { exchange_id = call, result = reference })
  assert(receipt.event.result.occurrence == reference.occurrence and receipt.event.result.data == nil)
  assert(receipt.image_acceptance.source.tool_call_id == call)
  assert(e.image(call) == data)
  e.recorded("message_completed", "done:" .. call, { message_id = "result:" .. call })
end

local a = engine()
a.send(control("session_start", "producer-A"), "sessions")
a.recorded("created", "created", { provenance = { provider = "fixture", model = "fixture", surface = "lead" } })
a.recorded("turn_started", "turn-started")
a.recorded("message_started", "calls", { message_id = "calls", role = "assistant" })
for _, call in ipairs({ "prior", "next", "live" }) do
  a.recorded("tool_exchange_started", "open:" .. call, { exchange_id = call, message_id = "calls" })
  a.recorded("tool_call_completed", "call:" .. call, { exchange_id = call,
    call = { id = call, name = "read_image", arguments = { path = call .. "/same.png" } } })
end
a.recorded("message_completed", "calls-done", { message_id = "calls" })
dispatch(a, "prior", "prior-local")
finish(a, "prior", settle(a, "prior-local", "occurrence-A", png_a), png_a)
local clean_a = { table.unpack(a.rows) }
-- A dies with both a dispatched route and an action request outstanding.
dispatch(a, "interrupted", "reused-local")

local function b_finishes(prefix, producer)
  producer = producer or "producer-B"
  local b = engine(prefix, "opening-B")
  b.send(control("session_start", producer, "opening-B"), "sessions")
  b.send(control("resume_done", producer, "opening-B"), "sessions")
  assert(b.image("prior") == png_a, "live adoption lost A's accepted image")
  dispatch(b, "next", "reused-local")
  finish(b, "next", settle(b, "reused-local", "occurrence-B", png_b), png_b)
  assert(b.image("prior") == png_a)
  return b
end

local function cold_open(prefix, producer, opening)
  local e = engine(prefix, opening)
  e.send(control("session_start", producer, opening), "sessions")
  e.send(control("resume_done", producer, opening), "sessions")
  return e
end

local function assert_import_rejects(rows, code)
  local ok, err = pcall(runtime.validate_import, rows)
  assert(not ok and err == string.format("conversation fact rejected at line %d: %s", #rows + 1, code),
    "expected " .. code .. " on the final row, got " .. (ok and "accepted" or tostring(err)))
end

local function cold_acceptance(cold_scenario)
  local domain = require("libs.conversation-manager.domain")
  local event_id, local_id, old_token = "image:next", "next-local", "unused-A"
  local old_result = domain.copy(a.result("prior"))
  a.recorded("message_started", "result:next", { message_id = "result:next", role = "tool", tool_call_id = "next" })
  local base = { table.unpack(a.rows) }
  local before = a.watermark()
  local function assert_state(e, data, sequence)
    assert(domain.equal(e.result("prior"), old_result), "A's accepted result changed")
    assert(e.image("next") == data and (data ~= nil or e.result("next") == nil), "wrong next result")
    assert(e.watermark() == sequence, "wrong conversation watermark")
  end
  local function append(e, reference)
    return e.append("tool_result_recorded", event_id, { exchange_id = "next", result = reference })
  end
  local function append_fresh(b)
    dispatch(b, "next", local_id)
    local reply = append(b, settle(b, local_id, "fresh-B", png_b))
    assert(reply.kind == "conversation.fact.recorded" and not reply.duplicate, tostring(reply.code or reply.kind))
    assert(reply.event.event_id == event_id and reply.event.sequence == before + 1)
    assert(reply.event.result.occurrence == "fresh-B" and reply.event.result.data == nil)
    assert(reply.image_acceptance.append.id == "fresh-B" and reply.image_acceptance.source.token == "fresh-B")
    assert_state(b, png_b, before + 1)
  end
  local function rows_with_b(prefix, b)
    local rows = { table.unpack(prefix) }
    for _, row in ipairs(b.rows) do rows[#rows + 1] = row end
    return rows
  end

  if cold_scenario == "cold-fresh" or cold_scenario == "cold-late-outcome" or cold_scenario == "cold-duplicate-append" then
    -- Derive the exact writer outcome in an uninterrupted A, but save only
    -- through the valid PNG append. No recorded or rejected outcome is saved.
    local append_index = #a.rows + 1
    local inline = output(local_id, old_token, png_a).output
    local reply = a.send({ kind = "conversation.fact.append", image_append_id = "pending-A",
      fact = { kind = "tool_result_recorded", event_id = event_id, conversation_id = "conversation",
        turn_id = "turn", run_id = "run", exchange_id = "next", result = inline } })
    assert(reply.kind == "conversation.fact.recorded" and not reply.duplicate)
    assert(reply.event.result.data == nil and reply.image_acceptance.append.id == "pending-A")
    assert_state(a, png_a, before + 1)
    local pending = { table.unpack(a.rows, 1, append_index) }
    local outcome = a.rows[append_index + 1]
    runtime.validate_import(pending)
    runtime.validate_import({ table.unpack(a.rows, 1, append_index + 1) })
    if cold_scenario == "cold-fresh" then
      -- Derive B's append and acceptance without A's unfinished append, so
      -- a failure in one reader cannot prevent testing the other reader.
      local independent_b = cold_open(base, "producer-B", "opening-B")
      append_fresh(independent_b)
      local saved = rows_with_b(pending, independent_b)
      local c = cold_open(saved, "producer-C", "opening-C")
      local ok, err = pcall(runtime.validate_import, saved)
      assert(ok and c.image("next") == png_b,
        "fresh B acceptance: " .. (ok and "private admission OK" or tostring(err))
        .. "; seeded B image restored: " .. tostring(c.image("next") == png_b))
      assert_state(c, png_b, before + 1)
    else
      local b = cold_open(pending, "producer-B", "opening-B")
      assert_state(b, nil, before)
      if cold_scenario == "cold-late-outcome" then
        local saved = rows_with_b(pending, b)
        saved[#saved + 1] = outcome
        b.receive(outcome)
        local diagnostic = b.emitted[#b.emitted]
        local ok, err = pcall(assert_import_rejects, saved, "missing_image_occurrence")
        assert(ok and diagnostic and diagnostic.kind == "conversation-manager.diagnostic"
            and diagnostic.event_id == event_id and diagnostic.code == "missing_image_occurrence",
          (ok and "private admission rejected correctly" or tostring(err))
          .. "; live code: " .. tostring(diagnostic and diagnostic.code)
          .. "; live watermark: " .. tostring(b.watermark()))
        assert_state(b, nil, before)
      else
        local saved = rows_with_b(pending, b)
        saved[#saved + 1] = pending[append_index]
        assert_import_rejects(saved, "ambiguous_image_occurrence")
      end
    end
    return
  end

  dispatch(a, "next", local_id)
  local reference = { type = "media", media_type = "image/png", filename = "same.png", occurrence = old_token }
  if cold_scenario == "cold-partial-action" then
    -- A saw the source receipt, but not the gate receipt. Even a matching
    -- gate result on B must not finish the old correlation.
    a.send(output(local_id, old_token, png_a), "actions")
    a.send({ kind = "tool.result", name = "read_image", id = local_id, output = reference }, "basic-tools")
  else
    reference = settle(a, local_id, old_token, png_a)
  end
  local b = cold_open(a.rows, "producer-B", "opening-B")
  assert_state(b, nil, before)
  if cold_scenario == "cold-partial-action" then
    b.send({ kind = "tool.result", name = "read_image", id = "outer:" .. local_id, output = reference }, "tool-gate")
  elseif cold_scenario == "cold-duplicate-token" then
    dispatch(b, "next", local_id)
    b.send(output(local_id, old_token, png_b), "actions")
  else
    assert(cold_scenario == "cold-unused-action")
    -- Prove these exact A rows authorize the append before the cut.
    local control_reply = append(a, reference)
    assert(control_reply.kind == "conversation.fact.recorded" and control_reply.image_acceptance.source.token == old_token)
    assert_state(a, png_a, before + 1)
  end
  local code = cold_scenario == "cold-duplicate-token" and "ambiguous_image_occurrence" or "missing_image_occurrence"
  local reply = append(b, reference)
  assert(reply.kind == "conversation.fact.rejected" and reply.event_id == event_id and reply.code == code,
    "expected " .. code .. ", got " .. tostring(reply.code or reply.kind) .. "; watermark: " .. tostring(b.watermark()))
  assert_state(b, nil, before)
  if cold_scenario == "cold-partial-action" then
    append_fresh(b)
    runtime.validate_import(rows_with_b(a.rows, b))
  end
end

if scenario:sub(1, 5) == "cold-" then
  cold_acceptance(scenario)
elseif scenario == "live" then
  local b = b_finishes(a.rows)
  -- An already accepted occurrence token is global even if its producer has gone.
  b.send(output("reused-local", "occurrence-A", png_b), "actions")
  local reply = b.append("tool_result_recorded", "retry-old-token", { exchange_id = "prior",
    result = { type = "media", media_type = "image/png", filename = "same.png", occurrence = "occurrence-A" } })
  assert(reply.kind == "conversation.fact.rejected" and reply.code == "ambiguous_image_occurrence")
  assert(b.image("prior") == png_a and b.image("next") == png_b)
elseif scenario == "seeded" then
  -- Generate B's real receipt without the two interrupted rows first, so this
  -- tests cold admission independently of whether live adoption works.
  local b = b_finishes(clean_a)
  local saved = { table.unpack(a.rows) }
  for _, row in ipairs(b.rows) do saved[#saved + 1] = row end
  saved[#a.rows + 1] = { origin = "step", payload = b.rows[1].payload, target = json.decode("null") }
  runtime.validate_import(saved)
  -- seed_log presents the JSON null target as absent, but sets historical.
  saved[#a.rows + 1] = b.rows[1]
  local c = engine(saved, "opening-C")
  c.send(control("session_start", "producer-C", "opening-C"), "sessions")
  assert(c.image("prior") == png_a and c.image("next") == png_b,
    "seeded reconstruction must recover both accepted images")
  local function invalid_import(rows, code)
    local ok, err = pcall(runtime.validate_import, rows)
    assert(not ok and err:find(code, 1, true), tostring(err))
  end
  -- A non-event cannot supply the bytes for an otherwise valid receipt.
  local non_event = { table.unpack(saved) }
  for i, row in ipairs(non_event) do
    local decoded = json.decode(row.payload)
    if decoded.body.image_occurrence == "occurrence-B" then
      non_event[i] = envelope(decoded.body, decoded.from, "request")
    end
  end
  invalid_import(non_event, "missing_image_occurrence")
  -- Even an uncorrelated result claims its occurrence ID in the original log.
  local orphan = { table.unpack(saved) }
  table.insert(orphan, #a.rows + 1, envelope(output("unknown", "occurrence-B", png_a), "actions"))
  invalid_import(orphan, "ambiguous_image_occurrence")

  -- A seeded lead must apply both exact receipts without borrowing the
  -- manager's store or treating the original start as live control.
  local seed_lead = assert(require("libs.agentic-loop").new({ tool_gate = "tool-gate", login_message = "fixture",
    provider = "fixture", sessions_root = ".", current_session_id = function() return "session" end,
    cancel_workflow_request = function() error("unexpected cancel") end,
    lead_program = { source_dir = ".", entry = "unused.mag" }, read_imported = true }, true))
  nefor.log = { error = function(message, err) error(message .. ": " .. err.code) end }
  local same = engine(saved, "same-engine", seed_lead)
  same.send(control("session_start", "producer-B", "same-engine"), "sessions")
  local lead_conversation = assert(seed_lead._internals.state.conversation:folded("conversation"))
  assert(lead_conversation.exchange_by_id.prior.result.data == png_a)
  assert(lead_conversation.exchange_by_id.next.result.data == png_b)
  -- A start-shaped row isn't a boundary without the validated original provenance.
  local body = control("session_start", "producer-B", "opening-B")
  local targeted = envelope(body, "sessions")
  targeted.target = "other"
  local ingress = envelope(body, "sessions")
  ingress.origin = "sessions"
  for _, lookalike in ipairs({ targeted, ingress, envelope(body, "mag"), envelope(body, "sessions", "request"),
      envelope(control("session_start", "producer-A", "opening-B"), "sessions"),
      envelope({ kind = body.kind, session_id = "session", producer_id = "producer-B", from_resume = true }, "sessions") }) do
    saved[#a.rows + 1] = lookalike
    local ok, err = pcall(runtime.validate_import, saved)
    assert(not ok and err:find("missing_image_occurrence", 1, true), tostring(err))
  end
else
  error("unknown image producer scenario")
end
