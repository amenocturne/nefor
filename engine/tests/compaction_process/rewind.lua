-- Synthetic messages only: real engine ingress, manager, session persistence and restart.
package.path = ROOT .. "/lua/?.lua;" .. ROOT .. "/lua/?/init.lua;" .. package.path
local actor = require("core.actor")
local ncp = require("core.ncp")
function dispatch(log) ncp.dispatch(log) end
actor.install()
require("core.replay_window").install()
local emit_as = require("core.envelope").emit_as
local json = nefor.json
local service = require("libs.conversation-manager.service").new()
local writer = service:writer()
local equal = require("libs.conversation-manager.domain").equal
local sessions = assert(require("libs.sessions").new { root = DIR .. "/sessions" })
actor.spawn(require("libs.conversation-manager.runtime").build { service = service })
actor.spawn(sessions)
actor.spawn(actor.identity_spec("fixture-mock", { BIN .. "/mock-plugin", "--script", DIR .. "/provider.lua", "--lua-root", ROOT .. "/lua" }))

local resumed = os.getenv("COMPACTION_TEST_PHASE") == "resume"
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

local saved, head, sequence, event_ids, small_request
local rejects, publication = 0, {}
local function observe(entry)
  local body = json.decode(entry.payload).body
  local kind = body.kind
  assert(kind ~= "ncp.delivery_failed" and kind ~= "conversation-manager.diagnostic")
  if kind == "sessions.session_start" and not resumed then
    emit { kind = "chat.input.submit", text = "open synthetic session" }
    append("open", "created", { provenance = { session = body.session_id, purpose = "lead" } })
    prompt("first", "first prompt")
    -- Keep individual message-completed deltas small; only the replacement
    -- containing the retained transcript should exceed admission.
    for i = 1, 8 do prompt("large-" .. i, string.rep('"é', 256 * 1024)) end
    prompt("last", "last prompt")
    emit { kind = "conversation.active.set", conversation_id = "rewind", request_id = "activate" }
  elseif kind == "conversation.active.changed" and not resumed then
    local c = assert(writer:owned("rewind"))
    head, sequence, event_ids = c.head, c.last_sequence, writer:stats().event_ids
    assert(c.pending_edit == nil)
    emit { kind = "conversation.rewind.request", request_id = "attempt", conversation_id = "rewind",
      expected_head = head, target_history_id = head }
  elseif kind == "conversation.rewind.rejected" then
    assert(not resumed and body.request_id == "attempt" and body.conversation_id == "rewind")
    assert(body.code == "conversation_context_too_large" and body.message:find("earlier prompt", 1, true))
    local c = assert(writer:owned("rewind"))
    assert(equal(c.head, head) and c.last_sequence == sequence and c.pending_edit == nil)
    assert(writer:stats().event_ids == event_ids and #publication == 0)
    rejects = rejects + 1
    if rejects == 1 then
      -- Same ID and head is a fresh rejection, not a duplicate acknowledgement.
      emit { kind = "conversation.rewind.request", request_id = "attempt", conversation_id = "rewind",
        expected_head = head, target_history_id = head }
    else
      emit { kind = "conversation.context.request", view = "model", request_id = "still-live", conversation_id = "rewind" }
    end
  elseif kind == "conversation.context.snapshot" and body.request_id == "still-live" then
    assert(rejects == 2 and body.found and body.context.watermark == sequence and #publication == 0)
    finish { session_id = sessions.current_id(), head = head, sequence = sequence, event_ids = event_ids }
  elseif kind == "sessions.resume_done" then
    local c = assert(writer:owned("rewind"))
    assert(#publication == 0 and equal(c.head, saved.head) and c.last_sequence == saved.sequence and c.pending_edit == nil)
    assert(writer:stats().event_ids == saved.event_ids)
    small_request = { kind = "conversation.rewind.request", request_id = "attempt", conversation_id = "rewind",
      expected_head = c.head, target_history_id = c.messages[1].history_id }
    emit(small_request)
  elseif kind == "conversation.fact.recorded" and body.event.kind == "rewind_committed" then
    assert(resumed and small_request and body.event.request_id == "attempt", "unexpected live or replayed fact")
    assert(body.event.sequence == saved.sequence + 1)
    publication[#publication + 1] = body.duplicate and "duplicate fact" or "fact"
  elseif kind == "conversation.projection.delta" and body.change.kind == "rewind_committed" then
    assert(resumed and small_request and not body.replay, "unexpected live or replayed replacement")
    assert(body.sequence == saved.sequence + 1 and #body.change.projection.messages == 0)
    assert(body.change.projection.pending_edit.text == "first prompt")
    publication[#publication + 1] = "delta"
  elseif kind == "conversation.rewind.committed" then
    assert(resumed and small_request and body.request_id == "attempt" and body.conversation_id == "rewind")
    local c = assert(writer:owned("rewind"))
    assert(#c.head == 0 and c.last_sequence == saved.sequence + 1 and c.pending_edit.text == "first prompt")
    assert(writer:stats().event_ids == saved.event_ids + 1)
    if body.duplicate then
      assert(table.concat(publication, ",") == "fact,delta,ack,duplicate fact")
      finish { session_id = sessions.current_id(), sequence = body.sequence }
    else
      assert(table.concat(publication, ",") == "fact,delta")
      publication[#publication + 1] = "ack"
      emit(small_request)
    end
  end
end
actor.spawn { name = "rewind-fixture", receive_msg = function(entry)
  local ok, err = pcall(observe, entry)
  if not ok then nefor.engine.shutdown { code = 1, grace_ms = 1000, reason = tostring(err) }; error(err) end
end }
if resumed then
  local file = assert(io.open(DIR .. "/result.json", "r"))
  saved = json.decode(file:read("*a")); file:close()
end
assert(sessions.init(saved and saved.session_id))
