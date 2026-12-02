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

-- Exercise the counterexample at the current send boundary without expanding
-- reconstruction's production projection. Forward the saved end immediately
-- before the saved submit, exactly as a less selective importer would.
local original_send = nefor.engine.send
local injected = {}
nefor.engine.send = function(payload, target)
  local ev = event.decode { payload = payload }
  if ev and ev.body.submission_id == "old-turn" then
    local file = assert(io.open(nefor.fs.data_root() .. "/sessions/" .. sessions.current_id() .. ".jsonl", "r"))
    for line in file:lines() do
      local row = nefor.json.decode(line)
      local saved = event.decode(row)
      if saved and saved.body.fixture_stale_frame then
        original_send(row.payload, row.target)
      end
    end
    assert(file:close())
  end
  original_send(payload, target)
  -- Put live traffic just after the first real chunk, before the next
  -- continuation. Copy the full opening identity into a targeted lookalike.
  if ev and ev.kind == protocol.replay_end.kind and not injected[ev.body.resume_id] then
    local body = ev.body
    injected[body.resume_id] = true
    emit("sessions", "resume-fixture", protocol.replay_start {
      session_id = body.session_id, producer_id = body.producer_id,
      resume_id = body.resume_id, request_id = body.request_id, fixture_interchunk = true,
    })
    emit("sessions", nil, protocol.session_start {
      session_id = body.session_id, producer_id = "different-producer", from_resume = true,
      resume_id = "malformed-opening", request_id = false, fixture_malformed_opening = true,
    })
    emit("fixture", nil, protocol.resume_requested { session_id = body.session_id, request_id = false })
    emit("fixture", nil, protocol.new_requested { request_id = "" })
    emit("fixture", nil, { kind = "action.request", id = "interchunk-action" })
    emit("fixture", nil, protocol.flush_requested { request_id = "interchunk-flush" })
  end
end

local live_reader = require("libs.sessions.replay").reader()
local context_requests = 0
local opening, historic, stale, completed = nil, 0, 0, 0
local ids = {}
local stale_frames, interchunk_flushes, rejected = 0, 0, 0
runtime.spawn {
  name = "resume-fixture",
  receive_msg = function(entry)
    local evt = event.decode(entry)
    if not evt then return end
    local kind, body = evt.kind, evt.body
    local historical = live_reader(entry, evt.decoded)
    if body.fixture_malformed_opening then
      assert(not historical, "malformed opener was not live traffic")
      return
    end
    if body.fixture_interchunk or body.id == "interchunk-action" or body.request_id == "interchunk-flush" then
      assert(not historical, "inter-chunk traffic became historical: " .. kind)
      if kind == protocol.flush_done.kind then
        assert(not body.error)
        interchunk_flushes = interchunk_flushes + 1
      end
    end
    if body.fixture_stale_frame then
      assert(historical, "saved end disturbed current replay")
      stale_frames = stale_frames + 1
    end
    if body.submission_id == "old-turn" or body.id == "old-invoke" or kind == "fixture.history" then
      assert(historical, "historic command became live")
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
      assert(stale == 1 and historic == 1 and body.replayed == 68)
      assert(stale_frames == 2 * (completed + 1))
      completed = completed + 1
      assert(rejected == 2 * completed, "malformed requests were not rejected before activation")
      assert(interchunk_flushes == completed, "lookalike hid inter-chunk flush")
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
    elseif kind == protocol.transition_failed.kind and body.message == "request_id must be absent or a non-empty string" then
      assert(body.before_activation and body.request_id == nil and body.resume_id == nil)
      rejected = rejected + 1
    elseif kind == "actor.handler_failed" or kind == protocol.transition_failed.kind then
      nefor.engine.shutdown { code = 1, reason = body.message, grace_ms = 100 }
    end
  end,
}
assert(sessions.init("first", "boot", boot_id))
