local lua_root = assert(os.getenv("FIXTURE_LUA_ROOT"))
package.path = lua_root .. "/?.lua;" .. lua_root .. "/?/init.lua;" .. package.path
local runtime = require("core.actor")
local protocol = require("nefor.session_protocol")
local event = require("core.event")
local emit = require("core.envelope").emit_as
local factory = require("libs.sessions")
local sessions = assert(factory.new { root = nefor.fs.data_root() .. "/sessions" })
local session_id = assert(os.getenv("FIXTURE_SESSION_ID"))
local saved = assert(sessions.open_saved(session_id, require("libs.conversation-manager.runtime").validate_import))
runtime.install(saved.rows)
runtime.spawn(sessions)
-- Keep the real broker running without a provider or tool process.
runtime.spawn(require("libs.tool-validator").build {
  classifier = "/unused-classifier",
  classifier_args = { ReadOnly = {}, Default = {} },
  submit = function() error("nothing is classified here") end,
  command_fastpaths = {},
})

local loop = assert(require("libs.agentic-loop").new {
  saved_session = session_id,
  current_session_id = sessions.current_id,
  sessions_root = nefor.fs.data_root() .. "/sessions",
  resolve_model_snapshot = function() return nil, "no lead runs here" end,
  provider = "fixture-provider",
  login_message = "fixture",
  lead_program = { source_dir = lua_root, entry = "unused.mag" },
})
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
      assert(context_requests == completed, "lead requested context before opening or more than once")
    elseif kind == "mag.load" or kind == "mag.build" or kind == "mag.execute" then
      error("historical input caused a graph effect: " .. kind)
    elseif kind == protocol.session_start.kind then
      assert(not opening and body.session_id == session_id)
      assert(body.request_id == "boot" and body.producer_id == sessions.producer_id())
      opening = body.producer_id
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
      assert(context_requests == completed, "opening did not request lead context")
      local witness = assert(io.open(nefor.fs.data_root() .. "/openings", "a"))
      assert(witness:write("complete\n"))
      assert(witness:close())
      nefor.engine.exit(0)
    elseif kind == "actor.handler_failed" or kind == protocol.transition_failed.kind then
      io.stderr:write(tostring(body.message) .. "\n"); nefor.engine.exit(1)
    end
  end,
}
saved.activate("boot")
