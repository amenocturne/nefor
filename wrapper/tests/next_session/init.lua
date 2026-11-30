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

function dispatch() end

local function send(body)
  nefor.engine.send(json.encode({ type = "event", from = "fixture", ts = nefor.engine.now(), body = body }))
end

local function submit(text)
  send(chat.submitted { text = text, request_id = text })
end

local request_id = "fixture-flush-" .. phase
local function finish(text)
  submit(text)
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

local replayed, in_replay = {}, false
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
      request_next(body.session_id)
    elseif kind == protocol.replay_start.kind then
      in_replay = true
    elseif kind == protocol.replay_end.kind then
      in_replay = false
    elseif kind == chat.submitted.kind and in_replay then
      replayed[#replayed + 1] = body.text
    elseif kind == protocol.resume_ended.kind then
      record("replayed", { session_id = body.session_id, texts = replayed })
      finish("after-resume")
    elseif kind == protocol.flush_done.kind and body.request_id == request_id then
      assert(not body.error, "session flush failed")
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
nefor.engine.defer(function() assert(sessions.init(resume), "session startup failed") end)
