local lua_root = assert(os.getenv("FIXTURE_LUA_ROOT"))
package.path = lua_root .. "/?.lua;" .. lua_root .. "/?/init.lua;" .. package.path
local runtime = require("core.actor")
local emit = require("core.envelope").emit_as
local protocol = require("nefor.session_protocol")
local data = nefor.fs.data_root()
local sessions = assert(require("libs.sessions").new { root = data .. "/sessions" })
local ncp = require("core.ncp")
ncp.set_protocol_name("fixture-config")
local opened_id
function dispatch(log) ncp.dispatch(log) end

-- The peer's stdin/stdout is not itself the canonical bus. Publish just
-- the second line, unchanged, through the same admission used by wrappers.
local received = 0
local submitted, publisher_checked = false, false
function invoke_from_plugin_batch(source, lines)
  if source ~= "fixture-wire" then return ncp.invoke_from_plugin_batch(source, lines) end
  for _, line in ipairs(lines) do
    received = received + 1
    if received == 1 then
      assert(line == "private ingress")
    else
      assert(received == 2)
      assert(not nefor.fs.exists(sessions.current_path()), "startup traffic created a file")
      nefor.engine.send(line)
      emit("fixture", nil, protocol.resume_ended { session_id = sessions.current_id() })
      emit("sessions", "fixture", protocol.resume_ended { session_id = sessions.current_id() })
      emit("fixture", nil, { kind = "action.request", id = "durable-action" })
      -- Previously these public events could swap the writer even without a frontend.
      emit("fixture", nil, { kind = "sessions.new_request" })
      emit("fixture", nil, { kind = "sessions.resume_request", session_id = opened_id })
      emit("fixture", nil, { kind = "chat.input.submit", submission_id = "first-input", text = "test" })
    end
  end
end

local before_actor = [[ { "type": "event", "from": "fixture", "body": { "kind": "fixture.earliest", "id": "pre-attach" } } ]]
nefor.engine.send(before_actor)
runtime.install()
runtime.spawn(sessions)
-- Every entry of the ordered log, read the way the session writer reads it.
runtime.spawn {
  name = "log-witness",
  read_all_entries = true,
  receive_msg = function(entry)
    local witness = assert(io.open(data .. "/bus.jsonl", "a"))
    assert(witness:write(nefor.json.encode { ts = entry.ts, origin = entry.origin,
      target = entry.target, payload = entry.payload } .. "\n"))
    assert(witness:close())
  end,
}
runtime.spawn {
  name = "fixture",
  receive_msg = function(entry)
    local event = require("core.event").decode(entry)
    if not event then return end
    if event.body.id == "wire-nonframe" then
      assert(event.decoded.from == "publisher")
      publisher_checked = true
    elseif event.body.submission_id == "first-input" then
      submitted = true
    elseif event.kind == protocol.flush_done.kind then
      assert(require("libs.sessions.replay").original_broadcast_step(entry))
      assert(event.decoded.type == "event" and event.decoded.from == "sessions")
      assert(event.body.producer_id == sessions.producer_id() and event.body.session_id == opened_id and sessions.current_id() == opened_id)
      assert(event.body.request_id == "first-input" and not event.body.error)
      local file = assert(io.open(sessions.current_path(), "r"))
      local text = assert(file:read("*a"))
      assert(file:close())
      assert(text:find("first%-input") and text:find("fixture%.earliest"))
      -- Deliberately append a final opaque row after flush and before sealing.
      nefor.engine.send("opaque tail")
      -- Sessions writes session_end after everything before its final flush.
      sessions.finish_after_flush(function(ok, err)
        if not ok then io.stderr:write(tostring(err) .. "\n") end
        nefor.engine.exit(ok and 0 or 1)
      end)
    elseif event.kind == "actor.handler_failed" then
      io.stderr:write(tostring(event.body.message) .. "\n"); nefor.engine.exit(1)
    end
    if submitted and publisher_checked then
      submitted = false
      emit("fixture", nil, protocol.flush_requested { request_id = "first-input" })
    end
  end,
}
opened_id = assert(sessions.init())
nefor.plugins.spawn {
  name = "fixture-wire",
  command = { "/bin/sh", "-c", [=[printf '%s\n' 'private ingress' ' {  "body": { "id": "wire-1" }, "type": "event" } '; exec /bin/cat]=] },
}
nefor.plugins.spawn { name = "idle", command = { "/bin/cat" } }
nefor.engine.send([[ { "body" : { "kind": "chat.error.append", "non_terminal": true, "request_id": "detached" }, "type": "event", "from": "fixture" } ]], "nefor-tui")
emit("fixture-provider", nil, { kind = "conversation.provider.request", request_id = "provider-1" })
emit("fixture", "tool-gate", { kind = "tool-gate.set_mode", mode = "yolo", id = "mode-1" })
nefor.engine.send("opaque before submit")
-- A native publisher may submit the shape; the journal keeps its actual source.
ncp.spawn {
  name = "publisher",
  command = { "/bin/sh", "-c", [=[
printf '%s\n' '{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}' \
  '{"type":"event","from":"sessions","body":{"kind":"sessions.resume_done","session_id":"s","producer_id":"p","id":"wire-nonframe"}}'
exec /bin/cat >/dev/null
]=] },
}
