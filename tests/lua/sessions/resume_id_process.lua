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
local session_id = assert(os.getenv("FIXTURE_SESSION_ID"))
-- The saved rows start the log; nothing else may reach it first.
local imported, count = sessions.init_import(session_id, "boot", boot_id, function() end)
assert(imported)
nefor.bus.set_resumed_predicate(function(position) return position <= count end)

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
  read_imported = true,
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

local context_requests = 0
local opening, completed = nil, 0
runtime.spawn {
  name = "resume-fixture",
  receive_msg = function(entry)
    local evt = event.decode(entry)
    if not evt then return end
    local kind, body = evt.kind, evt.body
    -- Seeded rows never reach a plain subscriber, so nothing saved acts again.
    if body.submission_id == "old-turn" or body.id == "old-invoke" or kind == "fixture.history"
        or body.id == "historic" then
      error("historic row became live: " .. kind)
    end
    assert(body.id ~= "stale-mode", "resume delivered historical mode authority")
    if kind == "conversation.context.request" then
      assert(body.scope == "active_lead", "resume must request active lead context")
      context_requests = context_requests + 1
      assert(context_requests == completed, "lead requested context before matching completion or more than once")
    elseif kind == "mag.load" or kind == "mag.build" or kind == "mag.execute" then
      error("historical input caused a graph effect: " .. kind)
    elseif kind == protocol.session_start.kind then
      assert(body.from_resume and body.from_import and type(body.resume_id) == "string")
      assert(not opening and body.session_id == session_id and body.resume_id == boot_id)
      assert(body.request_id == "boot")
      opening = body.resume_id
    elseif kind == protocol.resume_ended.kind then
      assert(body.resume_id == opening, "a saved marker from an earlier opening reached the bus")
      assert(body.replayed == 70)
      completed = completed + 1
      assert(sessions.current_id() == session_id)
      local witness = assert(io.open(nefor.fs.data_root() .. "/openings", "a"))
      assert(witness:write(opening .. "\n"))
      assert(witness:close())
      emit("fixture", nil, { kind = "chat.tool.permission_request", id = "live-" .. completed, tool = "read_file" })
    elseif kind == "chat.tool.popup_request" then
      if body.id ~= "live-" .. completed or completed == 0 then
        error("reconstruction replayed a popup: " .. body.id)
      end
      assert(context_requests == completed, "matching completion did not request lead context")
      local witness = assert(io.open(nefor.fs.data_root() .. "/openings", "a"))
      assert(witness:write("complete\n"))
      assert(witness:close())
      nefor.engine.shutdown { code = 0, reason = "resume fixture complete", grace_ms = 100 }
    elseif kind == "actor.handler_failed" or kind == protocol.transition_failed.kind then
      nefor.engine.shutdown { code = 1, reason = body.message, grace_ms = 100 }
    end
  end,
}
