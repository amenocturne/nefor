-- Provider-free composition for the real wrapper/engine/connector handoff.
local json = nefor.json
local trace_path = assert(os.getenv("FIXTURE_TRACE"))
local mode = "auto"
local argv = nefor.runtime.argv
assert(argv[1] == "--channel" and argv[2] and argv[2] ~= "", "missing wrapper channel")
local channel, resume = argv[2], argv[4]
local phase = resume and "second" or "first"
assert(#argv == 2 or (#argv == 6 and argv[3] == "--resume"
  and argv[5] == "--permission-mode" and argv[6] == mode), "unexpected wrapper argv")

local function record(event, fields)
  fields.event = event
  local fh = assert(io.open(trace_path, "a"))
  assert(fh:write(json.encode(fields), "\n"))
  assert(fh:close())
end

local previous_pid = ""
if resume then
  local fh = assert(io.open(trace_path, "r"))
  local first = json.decode(assert(fh:read("*l")))
  assert(fh:close())
  assert(first.event == "first.boot" and type(first.pid) == "number")
  previous_pid = tostring(first.pid)
end

-- At replacement init, signal 0 still sees a zombie. Checking here (not
-- after the wrapper exits) distinguishes a reaped engine from an overlapping one.
local probe, probe_error = nefor.engine.exec { "/bin/sh", "-c", [[
    printf '%s\n' "$PPID"
    if [ -n "$1" ] && kill -0 "$1" 2>/dev/null; then exit 1; fi
  ]], "probe", previous_pid }
assert(probe, probe_error)
local pid = assert(tonumber(probe.stdout), "could not determine engine PID: " .. probe.stderr)
assert(probe.code == 0, "replacement engine initialized before first engine was reaped")
record(phase .. ".boot", {
  pid = pid, argv = argv, executable = assert(nefor.engine.executable()),
  version = nefor.engine.version(),
})

local lua_root = assert(os.getenv("FIXTURE_LUA_ROOT"))
package.path = lua_root .. "/?.lua;" .. lua_root .. "/?/init.lua"
local actor = require("core.actor")
local decode = require("core.event").decode
local chat = require("nefor.chat_protocol")
local protocol = require("nefor.session_protocol")
local data = assert(os.getenv("NEFOR_DATA_DIR"))
local sessions = assert(require("libs.sessions").new { root = data .. "/sessions" })

local ncp = require("core.ncp")
dispatch = ncp.dispatch
invoke_from_plugin = ncp.invoke_from_plugin

local function send(body, target)
  nefor.engine.send(json.encode({ type = "event", from = "fixture", ts = nefor.engine.now(), body = body }), target)
end

local function submit(text)
  send(chat.submitted { text = text, request_id = text })
end

local request_id = "fixture-flush-" .. phase
local effects = { "provider.submit", "tool.invoke", "chat.popup", "gate.set_mode" }
local function activity(label)
  for _, kind in ipairs(effects) do
    send({ kind = kind, label = label }, "fixture-idle")
  end
end

local function finish(text)
  submit(text)
  activity(phase)
  send(protocol.flush_requested { request_id = request_id })
end

local function fail(reason)
  nefor.log.error(reason)
  nefor.engine.shutdown { code = 1, reason = reason, grace_ms = 500 }
end

local function request_next(session_id)
  local accepted, ack_error
  local spawned, err = pcall(nefor.process.spawn, {
    cmd = data .. "/bin/nefor-connector",
    args = { channel },
    -- Send the one request and close stdin. The connector half-closes the
    -- socket's write side on EOF, but keeps reading the ACK.
    stdin = json.encode({ next_session = { resume = session_id, permission_mode = mode } }) .. "\n",
    on_stdout = function(line)
      local ok, ack = pcall(json.decode, line)
      if accepted or not ok or type(ack) ~= "table" or ack.accepted ~= true then
        ack_error = "invalid or repeated wrapper ACK: " .. line
      else
        accepted = true
      end
    end,
    on_stderr = function(line) nefor.log.error("fixture connector: " .. line) end,
    on_exit = function(code)
      -- The runtime delivers output before exit. A logged callback error
      -- does not stop the engine, and the wrapper cannot see this status.
      if ack_error then
        fail(ack_error)
      elseif not accepted then
        fail("connector exited before acceptance, code " .. code)
      elseif code ~= 0 then
        fail("connector failed after acceptance, code " .. code)
      else
        record("accepted", { session_id = session_id })
        finish("after-ack")
      end
    end,
  })
  if not spawned then fail(tostring(err)) end
end

local function observe_fold()
  local rows, texts = {}, {}
  local conversation = require("libs.conversation-manager.service").new()
  local writer = conversation:writer()
  nefor.bus.on_fold(function(entry, attached)
    if entry.historical then
      rows[#rows + 1] = { ts = entry.ts, origin = entry.origin, target = entry.target, payload = entry.payload }
    end
    local event = decode(entry)
    if not event then return end
    if event.kind == chat.submitted.kind then
      texts[#texts + 1] = event.body.text
    elseif event.kind == "conversation.fact.recorded" then
      assert(writer:apply_recorded(event.body.event))
    elseif event.kind == protocol.resume_ended.kind and resume and not entry.historical then
      record(attached and "late" or "replayed", {
        session_id = event.body.session_id, texts = texts, rows = rows,
        watermark = conversation:reader():watermark("fixture-conversation"),
      })
    end
  end)
end
observe_fold()

local opening = require("libs.sessions").new_resume_id()
local effect_count = 0
actor.install()
actor.spawn(sessions)
actor.spawn {
  name = "fixture",
  receive_msg = function(entry)
    local event = decode(entry)
    if not event then return end
    local kind, body = event.kind, event.body
    if kind == "engine.shutdown" then
      record(phase .. ".shutdown", { pid = pid })
    elseif kind == protocol.session_start.kind and not resume then
      submit("before-request")
      nefor.engine.send("  opaque payload \t", "fixture-idle")
      local store = require("libs.conversation-manager").new()
      local _, err, _, fact = store:append {
        event_id = "created", conversation_id = "fixture-conversation", kind = "created",
        provenance = { session = body.session_id, purpose = "lead" },
      }
      send { kind = "conversation.fact.recorded", event = assert(fact, err and err.code), session_id = body.session_id }
      send(protocol.resume_ended { session_id = body.session_id, resume_id = "stale", replayed = 0 })
      request_next(body.session_id)
    elseif kind == protocol.resume_ended.kind and body.resume_id == opening then
      observe_fold()
      finish("after-resume")
    elseif body.label then
      if body.label ~= phase then return fail("historical effect reached live handler: " .. kind) end
      effect_count = effect_count + 1
    elseif kind == protocol.flush_done.kind and body.request_id == request_id then
      assert(not body.error, "session flush failed")
      assert(effect_count == #effects, "live effects did not execute exactly once")
      nefor.engine.shutdown { code = 0, reason = "fixture " .. phase, grace_ms = 500 }
    elseif kind == protocol.transition_failed.kind or kind == protocol.persistence_failed.kind then
      error(body.message)
    end
  end,
}

-- Serve mode ends when its last broker peer leaves. Keep one quiet peer
-- until the broker closes stdin, so the connector callbacks can drive shutdown.
nefor.plugins.spawn {
  name = "fixture-idle",
  command = { "/bin/sh", "-c", "while IFS= read -r line; do :; done" },
}
-- Replacement imports before any live publication (including plugin readiness).
if resume then
  if not sessions.init_import(resume, nil, opening) then
    nefor.engine.defer(function() fail("session startup import failed") end)
  end
else
  assert(sessions.init(), "session startup failed")
end
