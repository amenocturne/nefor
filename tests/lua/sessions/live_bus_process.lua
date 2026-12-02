local lua_root = assert(os.getenv("FIXTURE_LUA_ROOT"))
package.path = lua_root .. "/?.lua;" .. lua_root .. "/?/init.lua;" .. package.path
local runtime = require("core.actor")
local emit = require("core.envelope").emit_as
local protocol = require("nefor.session_protocol")
local data = nefor.fs.data_root()
local sessions = assert(require("libs.sessions").new { root = data .. "/sessions" })
local cursor = 0
function dispatch(log)
  local witness = assert(io.open(data .. "/bus.jsonl", "a"))
  for i = cursor + 1, #log do
    assert(witness:write(nefor.json.encode(log[i]) .. "\n"))
  end
  assert(witness:close())
  cursor = #log
end

-- The peer's stdin/stdout is not itself the canonical bus. Publish just
-- the second line, unchanged, through the same admission used by wrappers.
local received = 0
function invoke_from_plugin_batch(source, lines)
  assert(source == "fixture-wire")
  for _, line in ipairs(lines) do
    received = received + 1
    if received == 1 then
      assert(line == "private ingress")
    else
      assert(received == 2)
      assert(not nefor.fs.exists(sessions.current_path()), "startup traffic created a file")
      nefor.engine.send(line)
      emit("fixture", nil, protocol.replay_start { session_id = sessions.current_id() })
      emit("sessions", "fixture", protocol.replay_start { session_id = sessions.current_id() })
      emit("fixture", nil, { kind = "action.request", id = "durable-action" })
      emit("fixture", nil, { kind = "chat.input.submit", submission_id = "first-input", text = "test" })
      emit("fixture", nil, protocol.flush_requested { request_id = "first-input" })
    end
  end
end

local before_actor = [[ { "type": "event", "from": "fixture", "body": { "kind": "fixture.earliest", "id": "pre-attach" } } ]]
nefor.engine.send(before_actor)
runtime.install()
runtime.spawn(sessions)
runtime.spawn {
  name = "fixture",
  receive_msg = function(entry)
    local event = require("core.event").decode(entry)
    if not event then return end
    if event.kind == protocol.flush_done.kind then
      assert(event.body.request_id == "first-input" and not event.body.error)
      local file = assert(io.open(sessions.current_path(), "r"))
      local text = assert(file:read("*a"))
      assert(file:close())
      assert(text:find("first%-input") and text:find("fixture%.earliest"))
      -- Deliberately append a final opaque row after flush and before shutdown.
      nefor.engine.send("opaque tail")
      nefor.engine.shutdown { code = 0, reason = "fixture complete", grace_ms = 100 }
    elseif event.kind == "actor.handler_failed" then
      nefor.engine.shutdown { code = 1, reason = event.body.message, grace_ms = 100 }
    end
  end,
}
assert(sessions.init())
nefor.plugins.spawn {
  name = "fixture-wire",
  command = { "/bin/sh", "-c", [=[printf '%s\n' 'private ingress' ' {  "body": { "id": "wire-1" }, "type": "event" } '; exec /bin/cat]=] },
}
nefor.plugins.spawn { name = "idle", command = { "/bin/cat" } }
nefor.engine.send([[ { "body" : { "kind": "chat.error.append", "non_terminal": true, "request_id": "detached" }, "type": "event", "from": "fixture" } ]], "nefor-tui")
emit("fixture-provider", nil, { kind = "conversation.provider.request", request_id = "provider-1" })
emit("fixture", "tool-gate", { kind = "tool-gate.set_mode", mode = "yolo", id = "mode-1" })
nefor.engine.send("opaque before submit")
