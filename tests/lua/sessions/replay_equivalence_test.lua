local json = nefor.json
local decoder = require("core.json_decode")
local owned = decoder.owned
local root = os.getenv("NEFOR_DATA_DIR") .. "/sessions"
nefor.fs.mkdir_p(root)
local sessions = assert(require("libs.sessions").new({ root = root }, true))
local path = root .. "/equivalence.jsonl"
local file = assert(io.open(path, "w"))
file:write(json.encode({ _session = true, session_id = "equivalence" }), "\n")
local expected = {}
local function record(body, from, target)
  local payload = json.encode({ type = "event", from = from or "fixture", body = body })
  expected[#expected + 1] = { payload = payload, target = target }
  file:write(json.encode({ origin = "step", payload = payload, target = target }), "\n")
end
local session = require("nefor.session_protocol")
local actor = require("nefor.actor_protocol")
-- Saved lifecycle commands must not reach the bus, regardless of sender.
-- Include both stray frame directions; only this opening can frame the scan.
for index, body in ipairs({
  session.new_requested { request_id = "saved-new" },
  session.resume_requested { session_id = "other", request_id = "saved-resume" },
  session.flush_requested { request_id = "saved-flush" },
  actor.shutdown {},
  session.replay_end { session_id = "equivalence", request_id = "saved-frame" },
  session.replay_start { session_id = "equivalence", request_id = "saved-frame" },
}) do
  local from = index % 2 == 0 and "sessions" or "fixture"
  local payload = json.encode({ type = "event", from = from, body = body })
  file:write(json.encode({ origin = "step", payload = payload }), "\n")
end
local facts = {
  { kind = "created", conversation_id = "c", provenance = { surface = "lead" } },
  { kind = "active_selected", conversation_id = "c" },
  { kind = "message_started", conversation_id = "c", message_id = "m", role = "user" },
  { kind = "content_chunk_appended", conversation_id = "c", message_id = "m",
    chunk = { kind = "text", data = "retained canonical text" } },
  { kind = "message_completed", conversation_id = "c", message_id = "m" },
}
for index, fact in ipairs(facts) do
  fact.sequence = index
  fact.event_id = "fact-" .. index
  record({ kind = "conversation.fact.recorded", session_id = "equivalence",
    duplicate = false, event = fact }, "conversation-manager")
end
for index = 1, 140 do
  record({ kind = index % 2 == 0 and "mag.arrival" or "tool.result", index = index,
    result = index % 35 == 0 and string.rep("escaped\"\\\n🌊", 131072) or "small",
    containers = json.decode('[[],{},null]'),
  }, "fixture", index % 3 == 0 and "archive" or nil)
end
file:write("invalid JSON\n", json.encode({ origin = "plugin", payload = "{}" }), "\n")
file:close()
local initial_file = assert(io.open(path, "r"))
local initial = initial_file:read("*a")
initial_file:close()
local function run(decode)
  decoder.owned = decode
  sessions._internals.reset_state()
  local reset = assert(io.open(path, "w"))
  assert(reset:write(initial))
  assert(reset:close())
  local manager = require("libs.conversation-manager.runtime").build()
  local sent = {}
  nefor.engine.send = function(payload, target)
    sent[#sent + 1] = { origin = "step", payload = payload, target = target }
  end
  sessions.init("equivalence", "request", "opening-under-comparison")
  local cursor, replayed, closed_frames = 1, 0, 0
  local in_frame, completed = false, false
  while cursor <= #sent do
    local entry = sent[cursor]
    local env = json.decode(entry.payload)
    local body = env.body
    local kind = body.kind
    assert(kind ~= session.new_requested.kind and kind ~= session.resume_requested.kind
      and kind ~= session.flush_requested.kind and kind ~= actor.shutdown.kind,
      "saved lifecycle command reached the bus: " .. kind)
    if kind == session.session_start.kind or kind == session.replay_start.kind
        or kind == session.replay_end.kind or kind == session.resume_ended.kind then
      assert(env.from == "sessions" and body.session_id == "equivalence" and body.request_id == "request",
        "replay lifecycle message belongs to the wrong opening")
    end
    if kind == session.session_start.kind then
      assert(cursor == 1 and body.from_resume and body.resume_id == "opening-under-comparison")
    elseif kind == session.replay_start.kind then
      assert(not in_frame and not completed, "nested replay frame or frame after completion")
      in_frame = true
    elseif kind == session.replay_end.kind then
      assert(in_frame, "replay end without a matching start")
      in_frame = false
      closed_frames = closed_frames + 1
    elseif kind == session.resume_ended.kind then
      assert(not completed and not in_frame and closed_frames > 0 and replayed == #expected,
        "resume must complete once, after all recorded deliveries and the last replay end")
      assert(body.replayed == #expected, "completion counts only delivered records")
      assert(body.resume_id == "opening-under-comparison")
      completed = true
    elseif in_frame then
      -- The frame, not the payload's bytes, identifies a stored delivery.
      replayed = replayed + 1
      local original = assert(expected[replayed], "unexpected recorded delivery")
      assert(entry.payload == original.payload, "recorded payload bytes changed at record " .. replayed)
      assert(entry.target == original.target, "recorded target changed at record " .. replayed)
      entry.recorded = true
    else
      assert(env.from ~= "fixture" and kind ~= "conversation.fact.recorded",
        "recorded delivery outside a replay frame")
    end
    if cursor == 1 then assert(kind == session.session_start.kind, "missing session start") end
    sessions.receive_msg(entry)
    manager.receive_msg(entry)
    cursor = cursor + 1
  end
  assert(completed and not in_frame, "replay did not close and complete")
  assert(sessions.ready())
  local state = manager._internals.get("c")
  assert(state, "canonical conversation must reconstruct")
  return sent, json.encode(state)
end
-- Object member order is unspecified. Array indices and container types still matter.
local function same(a, b)
  if type(a) ~= type(b) then return false end
  if type(a) ~= "table" then return a == b end
  if json.is_array(a) ~= json.is_array(b) then return false end
  for k, v in pairs(a) do if not same(v, b[k]) then return false end end
  for k in pairs(b) do if a[k] == nil then return false end end
  return true
end
local baseline, baseline_state = run(json.decode)
local optimized, optimized_state = run(owned)
assert(#baseline == #optimized, "total emission count changed")
for index, entry in ipairs(baseline) do
  local other = optimized[index]
  assert(entry.recorded == other.recorded, "recorded delivery position changed at emission " .. index)
  assert(entry.target == other.target, "target changed at emission " .. index)
  -- Stored deliveries in both runs already matched the original bytes in record order.
  if not entry.recorded then
    assert(same(json.decode(entry.payload), json.decode(other.payload)),
      "regenerated message changed at emission " .. index)
  end
end
assert(same(json.decode(baseline_state), json.decode(optimized_state)))
sessions._internals.reset_state()
decoder.owned = owned
local final_file = assert(io.open(path, "r"))
local bytes = final_file:read("*a")
assert(bytes:sub(1, #initial) == initial, "resume changed existing rows")
local appended = {}
for line in bytes:sub(#initial + 1):gmatch("([^\n]+)\n") do
  appended[#appended + 1] = json.decode(line).payload
end
local index = 0
for _, entry in ipairs(optimized) do
  if not entry.recorded then
    index = index + 1
    assert(appended[index] == entry.payload, "resume appended imported traffic or dropped live traffic")
  end
end
assert(index == #appended)
final_file:close()
