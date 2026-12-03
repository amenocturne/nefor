local factory = require("libs.sessions")
local root = os.getenv("NEFOR_DATA_DIR")
local json, engine = nefor.json, nefor.engine
local real_open = io.open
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
local function rejected(actor, line)
  assert(not actor.current_id() and not actor.ready())
  assert(#emitted == 1 and emitted[1].body.kind == "sessions.transition_failed")
  assert(emitted[1].body.before_activation == true)
  assert(emitted[1].body.message:find("session line " .. line .. ": injected frame rejection", 1, true))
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
rejected(raw, 2)
deny = nil
assert(raw.init("saved", "req", "raw") == "saved" and raw.ready())
assert(writers == 1 and seeds == 0 and defers == 1)
assert(checks[2].frame == emitted[2].frame and emitted[2].body.source_producer_id == "old")
assert(emitted[3].frame == payload and emitted[3].target == "fixture")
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
assert(emitted[3].frame == payload and emitted[3].target == "fixture")
legacy.handle_shutdown()
