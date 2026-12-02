local replay = require("libs.sessions.replay")
local session = require("nefor.session_protocol")
local json = nefor.json

local function row(body, from, target)
  return { origin = "step", target = target,
    payload = json.encode { type = "event", from = from or "sessions", body = body } }
end

local function opening(producer, opts)
  opts = opts or {}
  return session.session_start { session_id = opts.session_id or "images", producer_id = producer,
    from_resume = opts.resume_id and true or nil, resume_id = opts.resume_id, request_id = opts.request_id }
end

local root = os.getenv("NEFOR_DATA_DIR") .. "/sessions"
nefor.fs.mkdir_p(root)
local sessions = assert(require("libs.sessions").new { root = root })
local path = root .. "/images.jsonl"
local file = assert(io.open(path, "w"))
file:write(json.encode { _session = true, session_id = "images" }, "\n")
local expected = {}
local function save(entry, producer, label)
  file:write(json.encode(entry), "\n")
  if label then expected[#expected + 1] = { entry = entry, producer = producer, label = label } end
end
local function request()
  -- Deliberately reuse an action ID in both saved producers and live.
  return row({ kind = "action.request", operation = "read_image", id = "action", executor = "executor",
    image_reference = true, tool_source = { name = "files", id = "capability" } }, "files")
end
local function result(occurrence)
  return row({ kind = "action.result", id = "action", caller = "files", image_occurrence = occurrence,
    output = { type = "media", media_type = "image/png", filename = "image.png", data = "YQ==" } }, "executor")
end
save(row(opening("original-A")))
save(request(), "original-A", "A request")
-- Exceed the record budget between causal image rows from the same producer.
for _ = 1, 64 do save(row({ kind = "tool.result" }, "fixture"), "original-A", "filler") end
save(row(opening("original-A", { resume_id = "same-engine" })))
save(row(opening("malformed", { request_id = false })))
save(row(opening("targeted"), nil, "files"))
save(row(opening("foreign-sender"), "fixture"))
save(row(opening("foreign-session", { session_id = "other" })))
save(result("a"), "original-A", "A result")
-- Old frame metadata cannot assign attribution to original rows.
save(row(session.replay_start { session_id = "images", producer_id = "original-A",
  resume_id = "same-engine", source_producer_id = "not-an-original-producer" }))
save(row(session.replay_end { session_id = "images", producer_id = "original-A", resume_id = "same-engine" }))
save(row(opening("original-B", { resume_id = "restart" })))
save(request(), "original-B", "B request")
save(result("b"), "original-B", "B result")
save(row({ kind = "conversation.fact.recorded", session_id = "images", duplicate = false,
  event = { kind = "created", conversation_id = "c", event_id = "created", sequence = 1 } },
  "conversation-manager"), "original-B", "canonical fact")
assert(file:close())
local function read_log()
  local fh = assert(io.open(path, "r"))
  local bytes = assert(fh:read("*a"))
  assert(fh:close())
  return bytes
end
local prefix = read_log()
local queue, bus, recorded = {}, {}, {}
local reader = replay.reader()
local index, chunk, completed = 0, 0, false
local image_chunks = {}
local live = request()
local function deliver(entry)
  bus[#bus + 1] = entry
  local env = json.decode(entry.payload)
  local historical, delimiter, source = reader(entry, env)
  if delimiter == "start" then
    chunk = chunk + 1
    assert(env.body.producer_id == sessions.producer_id())
    assert(source == nil)
  elseif historical then
    index = index + 1
    local original = assert(expected[index], "unexpected replay delivery")
    assert(entry.payload == original.entry.payload and entry.target == original.entry.target, original.label)
    assert(source == original.producer and source ~= sessions.producer_id(), original.label .. ": wrong producer")
    image_chunks[original.label] = chunk
  else
    assert(source == nil, "source leaked out of the replay chunk")
    if entry == live then
      assert(not completed and chunk == 1, "live action must be observed between chunks")
    elseif env.body.kind == session.session_start.kind then
      assert(#bus == 1 and env.body.producer_id == sessions.producer_id(), "saved start was republished")
    elseif env.body.kind == session.resume_ended.kind then
      assert(env.body.replayed == #expected)
      completed = true
    end
  end
  if not historical or delimiter == "start" then recorded[#recorded + 1] = entry.payload end
  sessions.receive_msg(entry)
end
nefor.engine.send = function(payload, target) deliver { origin = "step", payload = payload, target = target } end
nefor.engine.defer = function(fn) queue[#queue + 1] = fn end
assert(sessions.init("images", "request", "cooperative"))
for i, next_chunk in ipairs(queue) do
  next_chunk()
  if i == 1 then deliver(live) end
end
assert(completed and sessions.ready() and index == #expected)
assert(image_chunks["A request"] < image_chunks["A result"])
assert(image_chunks["A result"] < image_chunks["B request"])
assert(image_chunks["B request"] == image_chunks["B result"])
local bytes = read_log()
assert(bytes:sub(1, #prefix) == prefix, "stored rows were rewritten")
local count = 0
for line in bytes:sub(#prefix + 1):gmatch("([^\n]+)\n") do
  count = count + 1
  assert(json.decode(line).payload == recorded[count], "recorder appended a projected row or lost a live row")
end
assert(count == #recorded)

-- A late, independent reader reconstructs the same attribution, even if a
-- targeted row would not be delivered to it. Original seeds are never frames.
local attached = replay.reader()
index = 0
for _, entry in ipairs(bus) do
  local historical, delimiter, source = attached(entry, json.decode(entry.payload))
  if historical and not delimiter then
    index = index + 1
    assert(source == expected[index].producer)
  else
    assert(source == nil)
  end
end
assert(index == #expected)

local history = replay.reader()
local active = { session_id = "images", producer_id = "live", resume_id = "warm", request_id = "request" }
local function frame(message, fields, from, target, seeded)
  local body = message(fields)
  local entry = row(body, from, target)
  entry.historical = seeded
  return history(entry, json.decode(entry.payload))
end
local function check(entry, want_historical, want_source)
  local historical, delimiter, source = history(entry, json.decode(entry.payload))
  assert(historical == want_historical and delimiter == nil and source == want_source)
end
local tagged = { session_id = "images", producer_id = "live", resume_id = "warm", request_id = "request",
  source_producer_id = "original-A" }
local wrong_opening = { session_id = "images", producer_id = "live", resume_id = "warm", request_id = "other",
  source_producer_id = "foreign" }
assert(not frame(session.replay_start, tagged)) -- no active opening
assert(not frame(session.session_start, opening("live", active)))
assert(not frame(session.replay_start, tagged, nil, "files"))
assert(not frame(session.replay_start, tagged, "other"))
assert(not frame(session.replay_start, wrong_opening))
assert(select(2, frame(session.replay_start, tagged, nil, nil, true)) == nil)
check(request(), false)
assert(select(2, frame(session.replay_start, tagged)) == "start")
assert(select(2, frame(session.replay_start, wrong_opening)) == nil)
assert(select(2, frame(session.replay_end, wrong_opening)) == nil)
assert(select(2, frame(session.replay_end, active, nil, "files")) == nil)
check(request(), true, "original-A")
check(row({ kind = "test.targeted" }, "fixture", "files"), true)
assert(select(2, frame(session.replay_end, active)) == "end")
check(request(), false)
-- Old or invalid optional metadata still frames traffic, and still reserves
-- the control shape at NCP ingress. Neither inherits a previous source ID.
for _, start in ipairs { active, { session_id = "images", producer_id = "live", resume_id = "warm",
    request_id = "request", source_producer_id = false } } do
  assert(replay.frame_control("sessions", session.replay_start(start)) == session.replay_start.kind)
  assert(select(2, frame(session.replay_start, start)) == "start")
  check(request(), true)
  assert(select(2, frame(session.replay_end, active)) == "end")
end
