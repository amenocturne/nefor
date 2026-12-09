local lua_root = assert(os.getenv("FIXTURE_LUA_ROOT"))
package.path = lua_root .. "/?.lua;" .. lua_root .. "/?/init.lua;" .. package.path
local actor = require("core.actor")
local ncp = require("core.ncp")
ncp.set_protocol_name("fixture-config")
local envelope = require("core.envelope")
local event = require("core.event")
local protocol = require("nefor.session_protocol")
local replay = require("libs.sessions.replay")
local mode = assert(os.getenv("FIXTURE_FLUSH_MODE"))
local data = nefor.fs.data_root()
local recorder = assert(require("libs.sessions").new {
  root = data .. "/sessions", allow_empty_handoff = mode:match("^private%-") ~= nil,
})

function dispatch(log) ncp.dispatch(log) end
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch
actor.spawn(recorder)
actor.install()
local id = assert(recorder.init())
local path = recorder.current_path()
local producer = recorder.producer_id()
local request = protocol.flush_requested {
  request_id = mode, session_id = id, producer_id = producer, allow_empty_handoff = true,
}
local targeted = mode:match("%-example$") ~= nil

nefor.bus.on_event(protocol.flush_done.kind, function(entry)
  local result = assert(event.decode(entry))
  local body = result.body
  assert(replay.original_broadcast_step(entry) and result.decoded.from == "sessions")
  assert(body.session_id == id and body.producer_id == producer and body.request_id == mode)
  if mode == "private-example" then
    assert(not body.error, body.error and body.error.message)
  else
    assert(body.error and body.error.code == "persistence_failed", "ordinary flush must fail for unpersisted empty session")
    assert(body.error.message == "No session transcript was opened for the request")
  end
  assert(not nefor.fs.exists(path), "an empty flush must not create a transcript")
  local proof = assert(io.open(data .. "/flush-proof", "w"))
  assert(proof:write(mode))
  assert(proof:close())
  nefor.engine.shutdown { code = 0, reason = "fixture complete", grace_ms = 100 }
end)
if targeted then
  nefor.plugins.spawn { name = "idle", command = { "/bin/cat" } }
  assert(envelope.checked_emit_as("example-agent", "sessions", request))
else
  ncp.spawn {
    name = "publisher",
    command = { "/bin/sh", "-c", [=[
      printf '%s\n' '{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}'
      IFS= read -r line || exit 1
      printf '%s\n' "$1"
      exec /bin/cat >/dev/null
    ]=], "publisher", nefor.json.encode { type = "event", from = "example-agent", target = "sessions", body = request } },
  }
end
