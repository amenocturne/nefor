-- Provider-free composition for the real frontend/engine handoff.
local json = nefor.json
local trace_path = assert(os.getenv("FIXTURE_TRACE"))
local scenario = os.getenv("FIXTURE_CASE")
local corrupt = scenario == "large-invalid-tail"
local large = scenario == "large" or corrupt
local argv = nefor.runtime.argv
assert(argv[1] == "--channel" and argv[2] and argv[2] ~= "", "missing wrapper channel")
local channel, resume = argv[2], argv[3] == "--resume" and argv[4]
local phase = resume and "second" or "first"
assert(#argv == 2 or (#argv == 4 and argv[3] == "--mode" and argv[4] == "safe") or (#argv == 6 and argv[3] == "--resume"
  and argv[5] == "--mode" and argv[6] == "safe"), "unexpected wrapper argv")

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
    ps -o ppid= -p "$PPID"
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

local function send(body, target)
  nefor.engine.send(json.encode({ type = "event", from = "fixture", ts = nefor.engine.now(), body = body }), target)
end

local function submit(text)
  send(chat.submitted { text = text, request_id = text })
end

local function history_burst()
  -- Cover one very large payload as well as a backlog of peer-addressed events.
  for i = 1, 1100 do
    send({ kind = "fixture.burst", index = i, text = ("result " .. i .. "\t"):rep(240) }, "fixture-idle")
    if i % 100 == 0 then nefor.engine.send("  opaque " .. i .. "\t", "fixture-idle") end
  end
  nefor.engine.send(("b"):rep(16 * 1024 * 1024 - 1), "fixture-idle")
end

local request_id = "fixture-flush-" .. phase
local effects = { "provider.submit", "tool.invoke", "chat.popup", "tool-gate.set_mode" }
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
  record(phase .. ".shutdown", { pid = pid })
  nefor.engine.exit(1)
end

local function request_next(session_id)
  local accepted = false
  local path = os.getenv("FIXTURE_CHANNEL") or channel
  local enqueue = nefor.process.connect_unix_lines(path, function(line)
    local ok, ack = pcall(json.decode, line)
    if ok and type(ack) == "table" and ack.input and ack.accepted == nil then return end
    if accepted or not ok or type(ack) ~= "table" or ack.accepted ~= true then
      return fail("invalid or repeated wrapper ACK: " .. line)
    end
    accepted = true
    record("accepted", { session_id = session_id })
    finish("after-ack")
  end, function(reason)
    fail("handoff channel closed: " .. reason)
  end)
  local request = { next_session = { resume = session_id } }
  local sent, err = enqueue(json.encode(request) .. "\n")
  if not sent then fail(tostring(err)) end
end

local service_lib = require("libs.conversation-manager.service")
local conversation_runtime = require("libs.conversation-manager.runtime")
local example_service = service_lib.new()
local conversation_id = "fixture-conversation"

local opening = require("libs.sessions").new_resume_id()

local function observe_fold(label)
  local texts, count = {}, 0
  local conversation = service_lib.new()
  local emitted = {}
  local runtime = conversation_runtime.build {
    service = conversation, resume_id = opening, read_imported = true,
    emit = function(payload) emitted[#emitted + 1] = json.decode(payload).body.kind end,
  }
  actor.spawn(runtime)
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
        ordinary_missing = example_service:reader():watermark(conversation_id) == nil,
      })
    end
  end)
end
if resume then observe_fold("early") end

local effect_count, current_openings = 0, 0
local flushed, peer_saw_live = false, not (resume and not corrupt)
local function stop_when_done()
  if flushed and peer_saw_live then
    record(phase .. ".shutdown", { pid = pid })
    nefor.engine.exit(0)
  end
end
actor.install()
actor.spawn(sessions)
if resume then
  actor.spawn(conversation_runtime.build { service = example_service, resume_id = opening })
end
actor.spawn {
  name = "fixture",
  receive_msg = function(entry)
    local event = decode(entry)
    if not event then return end
    local kind, body = event.kind, event.body
    if kind == protocol.session_start.kind and not resume then
      submit("before-request")
      nefor.engine.send("  opaque payload \t", "fixture-idle")
      local original = service_lib.new()
      local writer = original:writer()
      local function fact(fact_kind, fields)
        fields.event_id = fact_kind
        fields.conversation_id = conversation_id
        fields.kind = fact_kind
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
      assert(event.decoded.from == "fixture-idle" and resume)
      peer_saw_live = true
      stop_when_done()
    elseif kind == protocol.transition_failed.kind or kind == protocol.persistence_failed.kind then
      if not (corrupt and resume and kind == protocol.transition_failed.kind) then fail(body.message) end
    end
  end,
}

-- A real tool-gate actor owns a process that logs every line reaching its
-- stdin. On a resume, the actor must forward none of the saved rows and must
-- forward the live ones; the process announces the first live row it sees.
local gate_lua = lua_root .. "/../plugins/tool-gate/lua"
package.path = gate_lua .. "/?.lua;" .. gate_lua .. "/?/init.lua;" .. package.path
actor.spawn(assert(require("libs.compositors.tools").gate_spec("fixture-idle", { "/bin/sh", "-c", [[
  printf '%s\n' '{"ready":true}'
  while IFS= read -r line; do
    printf '%s\n' "$line" >> "peer-$1.jsonl"
    case "$line" in
      *'"second"'*) printf '%s\n' '{"kind":"fixture.peer_seen"}' ;;
    esac
  done
]], "fixture-idle", phase }, { instruction_cwd = nefor.engine.cwd() })))
invoke_from_plugin_batch = actor.invoke_from_plugin_batch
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
  local opened, saved_count = sessions.init_import(resume, nil, opening, conversation_runtime.validate_import)
  if not opened then
    nefor.engine.defer(function() fail("session startup import failed") end)
  else
    nefor.bus.set_resumed_predicate(function(position) return position <= saved_count end)
    if large then snapshot(sessions.current_path(), "after-import.jsonl") end
  end
else
  assert(sessions.init(), "session startup failed")
end
