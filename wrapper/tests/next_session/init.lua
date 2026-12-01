-- Provider-free composition for the real wrapper/engine/connector handoff.
local json = nefor.json
local trace_path = assert(os.getenv("FIXTURE_TRACE"))
local mode = "auto"
local scenario = os.getenv("FIXTURE_CASE")
local corrupt = scenario == "large-invalid-tail"
local large = scenario == "large" or corrupt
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

local function history_burst()
  -- More peer-addressed events than fit in an egress queue, plus mixed
  -- opaque records and an opaque payload exactly at the native line limit.
  for i = 1, 1100 do
    send({ kind = "fixture.burst", index = i, text = ("result " .. i .. "\t"):rep(240) }, "fixture-idle")
    if i % 100 == 0 then nefor.engine.send("  opaque " .. i .. "\t", "fixture-idle") end
  end
  nefor.engine.send(("b"):rep(16 * 1024 * 1024 - 1), "fixture-idle")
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

local service_lib = require("libs.conversation-manager.service")
local conversation_runtime = require("libs.conversation-manager.runtime")
local starter_service = service_lib.new()
local conversation_id = "fixture-conversation"

local function observe_fold(label)
  local texts, count = {}, 0
  local conversation = service_lib.new()
  local emitted = {}
  local runtime = conversation_runtime.build {
    service = conversation,
    emit = function(payload) emitted[#emitted + 1] = json.decode(payload).body.kind end,
  }
  local fh = resume and assert(io.open("fold-" .. label .. ".jsonl", "w"))
  nefor.bus.on_fold(function(entry, attached)
    if entry.historical then
      if corrupt then return fail("invalid batch exposed a historical prefix") end
      assert(attached == (label == "late"), "incorrect attachment position")
      assert(fh:write(json.encode({ ts = entry.ts, origin = entry.origin,
        target = entry.target, payload = entry.payload }), "\n"))
      count = count + 1
    end
    local event = decode(entry)
    if not event then return end
    if event.kind == chat.submitted.kind then
      texts[#texts + 1] = event.body.text
    elseif event.kind == "conversation.fact.recorded" then
      -- The actual starter runtime sees only imported canonical facts here;
      -- its existing publication path is captured, never sent to the bus.
      if resume and entry.historical then runtime.receive_msg(entry, true) end
    elseif event.kind == protocol.transition_failed.kind and corrupt and resume then
      assert(not entry.historical and count == 0)
      assert(fh:close())
      record("rejected", { message = event.body.message })
    elseif event.kind == protocol.resume_ended.kind and resume and not entry.historical then
      assert(fh:close())
      local reader = conversation:reader()
      record(attached and "late" or "replayed", {
        session_id = event.body.session_id, resume_id = event.body.resume_id,
        texts = texts, count = count, replayed = event.body.replayed,
        watermark = reader:watermark(conversation_id),
        active = runtime._internals.active_conversation_id(), emitted = emitted,
        projection = reader:conversation(conversation_id),
        context = reader:context(conversation_id),
        ordinary_missing = starter_service:reader():watermark(conversation_id) == nil,
      })
    end
  end)
end
if resume then observe_fold("early") end

local opening = require("libs.sessions").new_resume_id()
local effect_count, current_openings = 0, 0
local flushed, peer_saw_live = false, not (resume and large)
local function stop_when_done()
  if flushed and peer_saw_live then
    nefor.engine.shutdown { code = 0, reason = "fixture " .. phase, grace_ms = 500 }
  end
end
actor.install()
actor.spawn(sessions)
if resume then
  actor.spawn(conversation_runtime.build { service = starter_service, resume_id = opening })
end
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
      local original = service_lib.new()
      local writer = original:writer()
      local function fact(kind, fields)
        fields.event_id = kind
        fields.conversation_id = conversation_id
        fields.kind = kind
        local _, err, _, saved = writer:append(fields)
        send { kind = "conversation.fact.recorded", event = assert(saved, err and err.code), session_id = body.session_id }
      end
      fact("created", { provenance = { session = body.session_id, purpose = "lead" } })
      fact("message_started", { message_id = "saved-message", role = "user" })
      fact("content_chunk_appended", { message_id = "saved-message", chunk = { kind = "text", data = "restored canonical text" } })
      fact("message_completed", { message_id = "saved-message" })
      fact("active_selected", {})
      local fh = assert(io.open("original-projection.json", "w"))
      local reader = original:reader()
      assert(fh:write(json.encode {
        projection = reader:conversation(conversation_id), context = reader:context(conversation_id),
      }))
      assert(fh:close())
      send(protocol.resume_ended { session_id = body.session_id, resume_id = "stale", replayed = 0 })
      if large then history_burst() end
      request_next(body.session_id)
    elseif kind == protocol.session_start.kind then
      assert(body.resume_id == opening and body.session_id == resume)
      current_openings = current_openings + 1
    elseif kind == protocol.resume_ended.kind then
      if not resume then return end
      if body.resume_id ~= opening or current_openings ~= 1 then
        return fail("wrong resume boundary reached live handler")
      end
      assert(sessions.current_id() == resume and sessions.ready())
      observe_fold("late")
      finish("after-resume")
    elseif kind == "fixture.burst" and resume then
      return fail("historical targeted event reached live handler")
    elseif body.label then
      if body.label ~= phase then return fail("historical effect reached live handler: " .. kind) end
      effect_count = effect_count + 1
    elseif kind == protocol.flush_done.kind and body.request_id == request_id then
      assert(not body.error, "session flush failed")
      assert(effect_count == #effects, "live effects did not execute exactly once")
      flushed = true
      stop_when_done()
    elseif kind == "fixture.peer_seen" then
      assert(event.decoded.from == "fixture-idle" and resume and large)
      peer_saw_live = true
      stop_when_done()
    elseif kind == protocol.transition_failed.kind or kind == protocol.persistence_failed.kind then
      if not (corrupt and resume and kind == protocol.transition_failed.kind) then fail(body.message) end
    end
  end,
}

-- Serve mode ends when its last broker peer leaves. Keep one quiet peer
-- until the broker closes stdin, so the connector callbacks can drive shutdown.
nefor.plugins.spawn {
  name = "fixture-idle",
  command = resume and large and not corrupt and { "/bin/sh", "-c", [[
    printf '%s\n' '{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}'
    while IFS= read -r line; do
      printf '%s\n' "$line" >> peer.jsonl
      case "$line" in
        *'"gate.set_mode"'*'"second"'*|*'"second"'*'"gate.set_mode"'*)
          printf '%s\n' '{"type":"event","body":{"kind":"fixture.peer_seen"}}' ;;
      esac
    done
  ]] } or { "/bin/sh", "-c", "while IFS= read -r line; do :; done" },
}
-- Replacement imports before any live publication (including plugin readiness).
local function snapshot(source, destination)
  local copy = assert(nefor.engine.exec { "/bin/cp", source, destination })
  assert(copy.code == 0, copy.stderr)
end

if resume then
  local path = data .. "/sessions/" .. resume .. ".jsonl"
  if corrupt then
    -- Valid JSON, invalid canonical row: force the seed binding to reject
    -- the last member, after it has decoded all preceding members.
    local fh = assert(io.open(path, "a"))
    assert(fh:write('{"payload":"missing required fields"}\n'))
    assert(fh:close())
  end
  if large then snapshot(path, "before.jsonl") end
  if not sessions.init_import(resume, nil, opening) then
    nefor.engine.defer(function() fail("session startup import failed") end)
  elseif large then
    -- Startup has seeded the entire batch but no live callback has run yet.
    snapshot(sessions.current_path(), "after-import.jsonl")
  end
else
  assert(sessions.init(), "session startup failed")
end
