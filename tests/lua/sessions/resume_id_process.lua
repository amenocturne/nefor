local lua_root = assert(os.getenv("FIXTURE_LUA_ROOT"))
package.path = lua_root .. "/?.lua;" .. lua_root .. "/?/init.lua;" .. package.path
local runtime = require("core.actor")
local protocol = require("nefor.session_protocol")
local ncp = require("core.ncp")
local event = require("core.event")
local emit = require("core.envelope").emit_as
local factory = require("libs.sessions")
local sessions = assert(factory.new { root = nefor.fs.data_root() .. "/sessions" })
local boot_id = factory.new_resume_id()

function dispatch(log) ncp.dispatch(log) end
runtime.install()
runtime.spawn(sessions)
-- Keep the real broker running without a provider or tool process.
nefor.plugins.spawn { name = "idle", command = { "/bin/sh", "-c", "/bin/cat >/dev/null" } }
runtime.spawn(require("libs.tool-validator").build {
  classifier = "/unused-classifier",
  classifier_args = { ReadOnly = {}, Default = {} },
  command_fastpaths = {},
})

local loop = assert(require("libs.agentic-loop").new {
  resume_id = boot_id,
  current_session_id = sessions.current_id,
  cancel_workflow_request = function() error("unexpected workflow cancellation") end,
  sessions_root = nefor.fs.data_root() .. "/sessions",
  tool_gate = "fixture-gate",
  provider = "fixture-provider",
  login_message = "fixture",
  lead_program = { source_dir = lua_root, entry = "unused.mag" },
})
loop.install()
runtime.spawn(loop)

-- An old end marker is indistinguishable from the current end to existing
-- readers. Blindly republishing whole logs would make the next old input live.
local replay_reader = require("libs.sessions.replay").reader()
assert(replay_reader(protocol.replay_start.kind))
assert(not replay_reader(protocol.replay_end.kind))
assert(not replay_reader("chat.input.submit"))

local live_reader = require("libs.sessions.replay").reader()
local context_requests = 0
local opening, historic, stale, completed = nil, 0, 0, 0
local ids = {}
runtime.spawn {
  name = "resume-fixture",
  receive_msg = function(entry)
    local evt = event.decode(entry)
    if not evt then return end
    local kind, body = evt.kind, evt.body
    local historical = live_reader(kind)
    if body.submission_id == "old-turn" then
      assert(historical, "historic submit became live")
    end
    assert(body.id ~= "stale-mode", "resume delivered historical mode authority")
    if kind == "conversation.context.request" then
      assert(body.scope == "active_lead", "resume must request active lead context")
      context_requests = context_requests + 1
      assert(context_requests == completed, "lead requested context before matching completion or more than once")
    elseif kind == "mag.load" or kind == "mag.build" or kind == "mag.execute" then
      error("historical input caused a graph effect: " .. kind)
    elseif kind == protocol.session_start.kind then
      assert(body.from_resume and type(body.resume_id) == "string")
      assert(body.session_id == (completed == 0 and "first" or "second"))
      if completed == 0 then assert(body.resume_id == boot_id) end
      assert(not ids[body.resume_id])
      ids[body.resume_id] = true
      opening, historic, stale = body.resume_id, 0, 0
    elseif kind == "chat.tool.permission_request" and body.id == "historic" then
      historic = historic + 1
    elseif kind == protocol.resume_ended.kind then
      if body.resume_id ~= opening then
        stale = stale + 1
        return
      end
      assert(stale == 1 and historic == 1 and body.replayed == 67)
      completed = completed + 1
      local witness = assert(io.open(nefor.fs.data_root() .. "/openings", "a"))
      assert(witness:write(opening .. "\n"))
      assert(witness:close())
      emit("fixture", nil, { kind = "chat.tool.permission_request", id = "live-" .. completed, tool = "read_file" })
    elseif kind == "chat.tool.popup_request" then
      if body.id ~= "live-" .. completed or completed == 0 then
        error("reconstruction replayed a popup: " .. body.id)
      end
      assert(context_requests == completed, "matching completion did not request lead context")
      if completed == 1 then
        emit("fixture", nil, protocol.resume_requested { session_id = "second", request_id = "switch" })
      else
        local witness = assert(io.open(nefor.fs.data_root() .. "/openings", "a"))
        assert(witness:write("complete\n"))
        assert(witness:close())
        nefor.engine.shutdown { code = 0, reason = "resume fixture complete", grace_ms = 100 }
      end
    elseif kind == "actor.handler_failed" or kind == protocol.transition_failed.kind then
      nefor.engine.shutdown { code = 1, reason = body.message, grace_ms = 100 }
    end
  end,
}
assert(sessions.init("first", "boot", boot_id))
