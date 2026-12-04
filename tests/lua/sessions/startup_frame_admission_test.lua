local factory = require("libs.sessions")
local root = os.getenv("NEFOR_DATA_DIR")
local json, engine = nefor.json, nefor.engine
local real_open = io.open
local clock = 0
engine.now = function() clock = clock + 1; return clock end
local path = root .. "/saved.jsonl"
local function wire(from, body)
  return json.encode { type = "event", from = from, ts = engine.now(), body = body }
end
local saved = wire("sessions", { kind = "sessions.session_start", session_id = "saved", producer_id = "old" })
local payload = wire("fixture", { kind = "test.saved", text = "an ordinary journal event" })
local function row(origin, frame, target)
  return json.encode { ts = engine.now(), origin = origin, target = target, payload = frame }
end
local bytes = table.concat({ json.encode { _session = true, session_id = "saved" },
  row("step", saved), row("fixture", payload), row("step", payload, "fixture"), "" }, "\n")
local file = assert(real_open(path, "w"))
assert(file:write(bytes)); assert(file:close())

local writers, seeds, defers, emitted, checks = 0, 0, 0, {}, {}
io.open = function(name, mode)
  if mode == "a" then writers = writers + 1 end
  return real_open(name, mode)
end
nefor.fs.open_verified_append = function(name, chunks)
  local reader = assert(real_open(name, "r"))
  local same = reader:read("*a") == table.concat(chunks)
  reader:close()
  if not same then return nil, "file bytes changed before append acquisition" end
  return io.open(name, "a")
end
engine.check_log_entry = function(entry) assert(type(entry.payload) == "string") end
local deny = "saved"
engine.check_frame = function(frame, target)
  local env = json.decode(frame)
  checks[#checks+1] = { frame = frame, target = target, body = env.body }
  if (deny == "saved" and frame == payload) or (deny == "control" and env.body.kind == "sessions.replay.start") then
    return nil, { message = "injected frame rejection" }
  end
  return true
end
engine.send = function(frame, target)
  emitted[#emitted+1] = { frame = frame, target = target, body = json.decode(frame).body }
end
engine.seed_log = function(rows)
  assert(#rows == 3 and rows[3].payload == payload and rows[3].target == "fixture")
  seeds = seeds + 1
end
engine.defer = function(step) defers = defers + 1; step() end
local validate = require("libs.conversation-manager.runtime").validate_import
local raw = assert(factory.new { root = root, validate_resume = validate })
local private = assert(factory.new { root = root })
local function rejected(actor, line, reason)
  assert(not actor.current_id() and not actor.ready())
  assert(#emitted == 1 and emitted[1].body.kind == "sessions.transition_failed")
  assert(emitted[1].body.before_activation == true)
  if reason then
    assert(emitted[1].body.message:find(reason, 1, true))
  else
    assert(emitted[1].body.message:find("session line " .. line .. ": injected frame rejection", 1, true))
  end
  assert(writers == 0 and seeds == 0 and defers == 0)
  local reader = assert(real_open(path, "r"))
  assert(reader:read("*a") == bytes); assert(reader:close())
  emitted, checks = {}, {}
end

assert(private.check_import("saved", validate):find("session line 4: injected frame rejection", 1, true))
assert(#emitted == 0 and writers == 0 and seeds == 0 and defers == 0)
assert(#checks == 2 and checks[2].target == "fixture")
assert(not private.init_import("saved", "req", "private", validate))
rejected(private, 4)
assert(not raw.init("saved", "req", "raw"))
rejected(raw, 4)

deny = "control"
assert(not raw.init("saved", "req", "raw"))
rejected(raw, 1)
deny = nil
local verified_append = nefor.fs.open_verified_append
nefor.fs.open_verified_append = function(name, chunks)
  -- Replace a byte after control admission but before append revalidation.
  local changed = bytes:gsub("ordinary", "modified", 1)
  local writer = assert(real_open(name, "w"))
  assert(writer:write(changed)); assert(writer:close())
  local handle, reason = verified_append(name, chunks)
  assert(not handle)
  local observed = assert(real_open(name, "r"))
  assert(observed:read("*a") == changed); assert(observed:close())
  writer = assert(real_open(name, "w"))
  assert(writer:write(bytes)); assert(writer:close())
  return nil, reason
end
assert(not raw.init("saved", "req", "changed"))
assert(emitted[1].body.resume_id == "changed")
rejected(raw, nil, "file bytes changed before append acquisition")
nefor.fs.open_verified_append = verified_append
assert(raw.init("saved", "req", "raw") == "saved" and raw.ready())
assert(writers == 1 and seeds == 0 and defers == 1)
assert(emitted[2].body.kind == "sessions.resume_loading")
assert(emitted[3].body.source_producer_id == "old")
assert(#emitted == 6)
for _, published in ipairs(emitted) do
  local found = false
  for _, admitted in ipairs(checks) do
    if admitted.frame == published.frame and admitted.target == published.target then found = true; break end
  end
  assert(found, "strict recorder emitted a frame it had not admitted: " .. published.body.kind)
end
assert(emitted[4].frame == payload and emitted[4].target == "fixture")
raw.handle_shutdown()

emitted, checks = {}, {}
assert(private.check_import("saved", validate) == nil and #emitted == 0)
assert(private.init_import("saved", "req", "private", validate) == "saved" and private.ready())
assert(writers == 2 and seeds == 1 and defers == 1)
assert(#emitted == 2 and emitted[2].body.kind == "sessions.resume_done")
private.handle_shutdown()

emitted, checks = {}, {}
deny = "saved"
local legacy = assert(factory.new { root = root })
assert(legacy.init("saved", "req", "cli") == "saved" and legacy.ready())
assert(#checks == 0 and writers == 3 and seeds == 1 and defers == 2)
assert(emitted[4].frame == payload and emitted[4].target == "fixture")
legacy.handle_shutdown()

-- The real connector preparer rejects only the freshly correlated frame;
-- the saved fact is ordinary, and passes both wire and conversation checks.
local conversation = require("nefor.conversation_protocol")
local cold_open = require("frontend.cold_open")
local fact = wire("conversation-manager", conversation.fact_recorded {
  session_id = "saved", event = { kind = "created", conversation_id = "lead", event_id = "fact-1", sequence = 1 },
})
local private_bytes = table.concat({ json.encode { _session = true, session_id = "saved" },
  row("step", saved), row("step", fact), "" }, "\n")
file = assert(real_open(path, "w"))
assert(file:write(private_bytes)); assert(file:close())
local reject_restore, prepared = true, nil
local strict = assert(factory.new { root = root })
local restore_line
engine.check_frame = function(line)
  assert(writers == 3 and seeds == 1)
  local body = json.decode(line).body
  if body._restore then
    assert(line:sub(-1) == "\n")
    if reject_restore then return nil, { message = "injected private admission rejection" } end
    assert(body._restore.producer_id == strict.producer_id() and body._restore.resume_id == "retry")
    restore_line = line
  end
  return true
end
engine.check_ncp_envelope = function() return true end
local function prepare(rows, opening, done, null)
  local send, err = cold_open.prepare(rows, opening, done, null)
  if not send then error(err, 0) end
  prepared = send
end
emitted = {}
assert(not strict.init_import("saved", "req-private", "rejected", validate, prepare))
assert(not strict.current_id() and not strict.ready() and not prepared and #emitted == 1)
local failure = emitted[1].body
assert(failure.kind == "sessions.transition_failed" and failure.before_activation == true)
assert(failure.session_id == "saved" and failure.request_id == "req-private" and failure.resume_id == "rejected"
  and failure.producer_id == strict.producer_id())
assert(failure.message:find("session line 3: injected private admission rejection", 1, true))
assert(writers == 3 and seeds == 1)
local reader = assert(real_open(path, "r"))
assert(reader:read("*a") == private_bytes); assert(reader:close())
reject_restore, emitted = false, {}
engine.seed_log = function(rows)
  assert(writers == 4 and #emitted == 0 and restore_line and prepared and #rows == 2 and rows[2].payload == fact)
  seeds = seeds + 1
end
assert(strict.init_import("saved", "req-retry", "retry", validate, prepare) == "saved" and strict.ready())
assert(writers == 4 and seeds == 2 and #emitted == 2)
local delivered = {}
assert(prepared(function(line) delivered[#delivered + 1] = line; return true end, error))
assert(#delivered == 3 and delivered[2] == restore_line)
assert(json.decode(delivered[1]).body.request_id == "req-retry" and json.decode(delivered[3]).body.replayed == 2)
strict.handle_shutdown()

-- The opt-in consumer must reject TUI egress before the recorder acquires
-- its append descriptor (not merely precheck the saved bus strings).
local bridge = require("libs.compositors.chat_bridge")
local receipts = require("libs.sessions.replay-receipts").new(function(admit)
  return require("libs.conversation-manager.runtime").prepare_cooperative_step(
    require("libs.conversation-manager.service").new():writer(), engine.now, admit)
end, bridge.prepare_wires(function() return true end))
local direct = assert(factory.new { root = root, validate_resume = validate, replay_receipts = receipts })
local writer_count, defer_count = writers, defers
local rejected_wire
engine.check_frame = function(line, target)
  assert(writers == writer_count)
  if target == "nefor-tui" then
    local env = json.decode(line)
    if env.body.kind == "conversation.projection.delta" then
      rejected_wire = line
      return nil, { message = "injected direct TUI admission rejection" }
    end
  end
  return true
end
engine.try_send_indexed = function() error("appended before admission") end
emitted = {}
assert(not direct.init("saved", "req-direct", "direct-rejected"))
assert(rejected_wire and writers == writer_count and defers == defer_count and not direct.ready(), emitted[1] and emitted[1].body.message)
assert(#emitted == 1 and emitted[1].body.before_activation and emitted[1].body.request_id == "req-direct")
assert(emitted[1].body.message:find("injected direct TUI admission rejection", 1, true))
