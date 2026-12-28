local lua_root = assert(os.getenv("FIXTURE_LUA_ROOT"))
package.path = lua_root .. "/?.lua;" .. lua_root .. "/?/init.lua;" .. package.path
local runtime = require("core.actor")
local protocol = require("nefor.session_protocol")
local event = require("core.event")
local emit = require("core.envelope").emit_as
local factory = require("libs.sessions")
local sessions = assert(factory.new { root = nefor.fs.data_root() .. "/sessions" })
local session_id = assert(os.getenv("FIXTURE_SESSION_ID"))
local saved = assert(sessions.open_saved(session_id, function() return true end))
runtime.install(saved.rows)
runtime.spawn(sessions)
-- Keep the real broker running without a provider or tool process.
runtime.spawn(require("libs.tool-validator").build {
  classifier = "/unused-classifier",
  classifier_args = { ReadOnly = {}, Default = {} },
  submit = function() error("nothing is classified here") end,
  command_fastpaths = {},
})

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
    if kind == protocol.session_start.kind then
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
