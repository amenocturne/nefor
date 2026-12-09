-- Synthetic messages only: real engine, manager, session persistence and restart.
package.path = ROOT .. "/lua/?.lua;" .. ROOT .. "/lua/?/init.lua;" .. package.path
local actor = require("core.actor")
local ncp = require("core.ncp")
ncp.set_protocol_name("fixture-config")
function dispatch(log) ncp.dispatch(log) end
function invoke_from_plugin(source, payload) ncp.invoke_from_plugin(source, payload) end
actor.install()
local emit_as = require("core.envelope").emit_as
local json = nefor.json
local service = require("libs.conversation-manager.service").new()
local writer = service:writer()
local equal = require("libs.conversation-manager.domain").equal
local history_path = require("nefor.history_path")
local sessions = assert(require("libs.sessions").new { root = DIR .. "/sessions" })
local resumed = os.getenv("COMPACTION_TEST_PHASE") == "resume"
local runtime = require("libs.conversation-manager.runtime")
-- The resumed phase seeds the saved session before anything reaches the log
-- and opens it once the mock is ready.
local witness, activate_opening
local resume_id = resumed and require("libs.sessions").new_resume_id() or nil
if resumed then
  local file = assert(io.open(DIR .. "/result.json", "r"))
  witness = json.decode(file:read("*a")); file:close()
  local opened, saved_count = sessions.init_import(witness.session_id, nil, resume_id,
    runtime.validate_import, nil, function(activate) activate_opening = activate end)
  assert(opened)
  nefor.bus.set_resumed_predicate(function(position) return position <= saved_count end)
end
actor.spawn(runtime.build { service = service, read_imported = resumed or nil, resume_id = resume_id })
actor.spawn(sessions)
actor.spawn(actor.identity_spec("fixture-mock", { BIN .. "/mock-plugin", "--script", DIR .. "/provider.lua", "--lua-root", ROOT .. "/lua" }))

local function emit(body) emit_as("rewind-fixture", nil, body) end
local function append(id, kind, fact)
  fact.event_id, fact.kind, fact.conversation_id = id, kind, "rewind"
  emit { kind = "conversation.fact.append", fact = fact }
end
local function prompt(id, text)
  append(id, "message_started", { message_id = id, role = "user" })
  append(id .. ":chunk", "content_chunk_appended", { message_id = id, chunk = { kind = "text", data = text } })
  append(id .. ":done", "message_completed", { message_id = id })
end
local function finish(result)
  local file = assert(io.open(DIR .. "/result.json", "w"))
  assert(file:write(json.encode(result))); assert(file:close())
  nefor.engine.shutdown { code = 0, grace_ms = 1000, reason = "rewind fixture complete" }
end

local large_count = 18
local function large_text(i) return string.rep(string.char(64 + i), 1024 * 1024) end
local function assert_message(c, id, path, text)
  local message = assert(c.message_by_id[id], id)
  assert(equal(message.history_id, path) and message.status == "completed", id)
  assert(#message.chunks == 1 and message.chunks[1].data == text, id)
end
local request
local publication = {}
local max_frame_bytes = 0
local function assert_rewound()
  local c = assert(writer:owned("rewind"))
  assert(equal(c.head, witness.retained_head) and c.last_sequence == witness.sequence)
  assert(writer:stats().event_ids == witness.event_ids)
end
local function observe(entry)
  max_frame_bytes = math.max(max_frame_bytes, #entry.payload + 1)
  local body = json.decode(entry.payload).body
  local kind = body.kind
  assert(kind ~= "ncp.delivery_failed" and kind ~= "conversation-manager.diagnostic"
    and kind ~= "conversation.fact.rejected", tostring(body.code or kind))
  if kind == "rewind-fixture.ready" then
    if resumed then activate_opening() else assert(sessions.init()) end
  elseif kind == "sessions.session_start" and not resumed then
    emit { kind = "chat.input.submit", text = "open synthetic session" }
    append("open", "created", { provenance = { session = body.session_id, purpose = "lead" } })
    -- The retained text alone exceeds one frame, independent of JSON escaping.
    for i = 1, large_count do prompt("large-" .. i, large_text(i)) end
    prompt("original", "original prompt")
    prompt("later", "later prompt")
    emit { kind = "conversation.active.set", conversation_id = "rewind", request_id = "activate" }
  elseif kind == "conversation.active.changed" and not resumed then
    local c = assert(writer:owned("rewind"))
    assert(#c.messages == large_count + 2)
    witness = { session_id = sessions.current_id(), original_head = c.head,
      retained_head = c.message_by_id["large-" .. large_count].history_id,
      target_history_id = c.message_by_id.original.history_id,
      sequence = c.last_sequence + 1, event_ids = writer:stats().event_ids + 1 }
    request = { kind = "conversation.rewind.request", request_id = "attempt", conversation_id = "rewind",
      expected_head = witness.original_head, message_id = "original" }
    emit(request)
  elseif kind == "conversation.fact.recorded" and body.event.kind == "rewind_committed" then
    local event = body.event
    assert(event.request_id == "attempt" and event.conversation_id == "rewind")
    assert(event.sequence == witness.sequence and equal(event.expected_head, witness.original_head))
    assert(equal(event.target_history_id, witness.target_history_id) and event.message_id == nil)
    publication[#publication + 1] = body.duplicate and "duplicate fact" or "fact"
  elseif kind == "conversation.projection.delta" and body.change.kind == "rewind_committed" then
    local change = body.change
    assert(body.conversation_id == "rewind" and body.sequence == witness.sequence)
    assert(not resumed, "a resume does not project imported facts again")
    assert(equal(change, { kind = "rewind_committed" }), "rewind delta must only mark the commit")
    publication[#publication + 1] = "delta"
    witness.live_delta_bytes = #entry.payload + 1
  elseif kind == "conversation.rewind.committed" then
    assert(not resumed and body.request_id == "attempt" and body.conversation_id == "rewind")
    assert(body.sequence == witness.sequence)
    assert_rewound()
    if body.duplicate then
      assert(table.concat(publication, ",") == "fact,delta,ack,duplicate fact")
      emit { kind = request.kind, request_id = "stale", conversation_id = request.conversation_id,
        message_id = request.message_id, expected_head = request.expected_head }
    else
      assert(table.concat(publication, ",") == "fact,delta")
      publication[#publication + 1] = "ack"
      emit(request)
    end
  elseif kind == "conversation.rewind.rejected" then
    assert(not resumed and body.request_id == "stale" and body.conversation_id == "rewind", body.code)
    assert(body.code == "stale_rewind_target", body.code)
    assert(table.concat(publication, ",") == "fact,delta,ack,duplicate fact")
    assert_rewound()
    witness.max_frame_bytes = max_frame_bytes
    finish(witness)
  elseif kind == "sessions.resume_done" then
    assert(resumed and body.session_id == witness.session_id)
    assert_rewound()
    prompt("edited", "edited prompt")
  elseif resumed and kind == "conversation.projection.delta"
      and body.change.kind == "message_completed" then
    local change = body.change
    assert((change.completed_text_message ~= nil) ~= (change.message ~= nil), "expected one completion variant")
    local message = change.completed_text_message or change.message
    if message.id ~= "edited" then return end
    assert(body.sequence == witness.sequence + 3)
    assert(#publication == 0)
    local c = assert(writer:owned("rewind"))
    assert(c.last_sequence == witness.sequence + 3)
    assert(#c.messages == large_count + 3)
    assert(equal(history_path.parent(c.head), witness.retained_head))
    assert(not equal(c.head, witness.target_history_id))
    assert_message(c, "edited", c.head, "edited prompt")
    assert_message(c, "original", witness.target_history_id, "original prompt")
    assert_message(c, "later", witness.original_head, "later prompt")
    local prefix = {}
    for i = 1, large_count do
      prefix[i] = 1
      assert_message(c, "large-" .. i, prefix, large_text(i))
    end
    witness.edited_head = c.head
    witness.max_frame_bytes = math.max(witness.max_frame_bytes, max_frame_bytes)
    finish(witness)
  end
end
actor.spawn { name = "rewind-fixture", receive_msg = function(entry)
  local ok, err = pcall(observe, entry)
  if not ok then nefor.engine.shutdown { code = 1, grace_ms = 1000, reason = tostring(err) }; error(err) end
end }

