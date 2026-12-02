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
  local function image(call)
    local conversation = assert(service:writer():owned("conversation"))
    local result = conversation.exchange_by_id[call].result
    return result and result.data
  end
  return { send = send, receive = receive, append = append, recorded = recorded, image = image, rows = rows, emitted = emitted }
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

if scenario == "live" then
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
elseif scenario == "cooperative" then
  local replayed = engine()
  replayed.send(control("session_start", "producer-A", "warm"), "sessions")
  replayed.send(control("replay.start", "producer-A", "warm"), "sessions")
  for i = 2, #clean_a do
    local row = clean_a[i]
    local kind = json.decode(row.payload).body.kind
    if kind == "action.request" then
      replayed.send(control("session_start", "inside-chunk"), "sessions")
      replayed.send(control("replay.end", "producer-A", "warm"), "sessions")
      replayed.send(control("replay.start", "producer-A", "warm"), "sessions")
    end
    if kind ~= "conversation.fact.append" or json.decode(row.payload).body.fact.kind == "tool_result_recorded" then
      replayed.receive(row)
    end
  end
  replayed.send(control("replay.end", "producer-A", "warm"), "sessions")
  assert(replayed.image("prior") == png_a, "chunk delimiters must not reset route correlation")
elseif scenario == "composed" then
  local equal = require("libs.conversation-manager.domain").equal
  local root = os.getenv("NEFOR_DATA_DIR") .. "/sessions"
  nefor.fs.mkdir_p(root)
  local sessions = assert(require("libs.sessions").new { root = root })
  -- B is the same process now reopening the file. Its saved route must not
  -- collide with a live route even though their producer IDs match.
  local b = b_finishes(clean_a, sessions.producer_id())
  local path = root .. "/session.jsonl"
  local file = assert(io.open(path, "w"))
  local expected_facts = {}
  local function save(row)
    local body = json.decode(row.payload).body
    if body.kind == "conversation.fact.recorded" then expected_facts[#expected_facts + 1] = body end
    assert(file:write(json.encode(row), "\n"))
  end
  local function filler()
    for _ = 1, 80 do save(envelope({ kind = "tool.result" }, "fixture")) end
  end
  assert(file:write(json.encode { _session = true, session_id = "session" }, "\n"))
  for _, row in ipairs(a.rows) do
    save(row)
    if json.decode(row.payload).body.kind == "action.request" and
        json.decode(row.payload).body.id == "prior-local" then filler() end
  end
  for _, row in ipairs(b.rows) do save(row) end
  filler()
  assert(file:close())
  local function bytes()
    local fh = assert(io.open(path, "r"))
    local value = assert(fh:read("*a"))
    assert(fh:close())
    return value
  end
  local original = bytes()
  local lead = assert(require("libs.agentic-loop").new({ tool_gate = "tool-gate", login_message = "fixture",
    provider = "fixture", sessions_root = root, current_session_id = function() return "session" end,
    cancel_workflow_request = function() error("unexpected cancel") end, lead_program = { source_dir = root, entry = "unused.mag" } }, true))
  nefor.log.error = function(...) local message, err = ...; error(message .. ": " .. tostring(type(err) == "table" and err.code or err)) end
  local warm = engine(nil, nil, lead)
  local replay, seen, chunks, queued = require("libs.sessions.replay").reader(), 0, 0, {}
  local ready, prior_request_chunk, prior_result_chunk, b_chunk

  nefor.engine.defer = function(fn) queued[#queued + 1] = fn end
  nefor.engine.send = function(payload, target)
    local env = json.decode(payload)
    if env.from == "engine" then
      assert(ready and target == "conversation-manager" and env.body.kind == "conversation.context.request",
        "lead emitted unexpected work during reconstruction: " .. env.body.kind)
      return
    end
    local row = { origin = "step", payload = payload, target = target }
    local historical, delimiter, producer = replay(row, env)
    if delimiter == "start" then chunks = chunks + 1 end
    local body = env.body
    if historical and body.kind == "conversation.fact.recorded" then
      seen = seen + 1
      assert(equal(body, expected_facts[seen]), "projection altered a saved canonical fact or receipt")
    elseif historical and body.kind == "action.request" and body.id == "prior-local" then
      prior_request_chunk = chunks
    elseif historical and body.kind == "action.result" then
      if body.image_occurrence == "occurrence-A" then prior_result_chunk = chunks end
      if body.image_occurrence == "occurrence-B" then
        assert(producer == sessions.producer_id())
        b_chunk = chunks
      end
    elseif not historical and body.kind == "sessions.resume_done" then
      ready = true
    end
    sessions.receive_msg(row)
    warm.receive(row)
  end
  assert(sessions.init("session", "request", "actual-cooperative-open"))
  local live_reference
  for i, fn in ipairs(queued) do
    fn()
    if i == 1 then
      assert(not ready and prior_request_chunk == 1)
      dispatch(warm, "live", "reused-local")
    elseif i == b_chunk then
      assert(not ready, "test must settle the live action between chunks")
      live_reference = settle(warm, "reused-local", "occurrence-live", png_a)
    end
  end
  assert(ready and sessions.ready() and live_reference and seen == #expected_facts)
  assert(prior_request_chunk < prior_result_chunk and prior_result_chunk < b_chunk)
  assert(bytes():sub(1, #original) == original, "reconstruction rewrote the original log")
  for _, body in ipairs(warm.emitted) do
    assert(body.kind == "conversation.projection.delta" and body.replay == true,
      "manager emitted a non-projection effect during replay: " .. body.kind)
  end
  local function lead_image(call)
    local c = assert(lead._internals.state.conversation:folded("conversation"))
    local result = c.exchange_by_id[call].result
    return result and result.data
  end
  assert(warm.image("prior") == png_a and warm.image("next") == png_b)
  assert(lead_image("prior") == png_a and lead_image("next") == png_b)
  finish(warm, "live", live_reference, png_a)
  assert(lead_image("live") == png_a)
else
  error("unknown image producer scenario")
end
