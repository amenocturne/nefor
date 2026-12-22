-- Exercise exec through the shared display fold and the real readiness barrier.
local chat = require("nefor.chat_protocol")
local loop = require("nefor.agentic_loop_protocol")
local account_usage = require("nefor.account_usage_protocol")
local frames, sent, exits, flushes = {}, {}, {}, 0
local receive, observe, deliver
nefor.engine.defer = function(f) f() end
nefor.process = { after = function() end }
nefor.bus.on_event = function(_, f) observe = f end
local usage = { command_ids = { "quota" } }
local submit = require("frontend.chat.commands").build(require("frontend.chat.slash").bind(usage), usage)
local commands = require("frontend.chat.controller").initial_state()
local exec = require("frontend.exec").new {
  required_plugins = { "mag" }, selected_provider = function() return "mock" end,
  tool_readiness = {}, loop = {
    is_ready = function() return true end,
    request_is_failing = function() return false end,
    interrupt_request = function(id) assert(id == "f") end,
    cancel = function() end,
  },
  shutdown = { stop = function(code) exits[#exits + 1] = code end },
}
require("frontend.actor").install {
  exec = exec, failed = error, model = {
    initial_state = { kind = "text", content = "open" }, view = function(state) return state end,
    update = function(state, body, is_input)
      if is_input and body.kind == "input.submit" then
        local effects
        commands, effects = submit(body, commands)
        return state, effects
      end
      return { kind = "text", content = body.answer or body.status }, {}
    end,
  },
  connect = function(f)
    receive = f
    return { send = function(frame) frames[#frames + 1] = frame; return true end }
  end,
  fold = function(f) deliver = f end,
  display = {
    [loop.request_completed.kind] = function(body) return body end,
    [chat.error_appended.kind] = function(body) return body end,
  },
  publish = function(body) sent[#sent + 1] = body end,
  quit = function() flushes = flushes + 1 end,
}
exec.listen(error)
local function entry(body, historical)
  return { origin = "step", historical = historical,
    payload = nefor.json.encode { type = "event", from = "engine", body = body } }
end
observe(entry { kind = "mag.hello" })
observe(entry({ kind = "mock.hello" }, true))
exec.opened("s")
observe(entry { kind = "tick" })
assert(#frames == 1 and frames[1].kind == "view")
observe(entry { kind = "mock.hello" })
assert(frames[2].type == "ready" and frames[2].session_id == "s")
local function control(id, kind, text)
  receive { type = "control", request_id = id, control = { type = kind, text = text } }
end
control("a", "prompt", " /stop ")
control("b", "steer", " café\n ")
control("c", "usage")
control("d", "compact")
control("e", "cancel")
assert(sent[1].kind == chat.submitted.kind and sent[1].text == " /stop " and sent[1].submission_id == "a")
assert(sent[2].kind == chat.nudged.kind and sent[2].text == " café\n " and not sent[2].submission_id)
assert(sent[3].kind == account_usage.query.kind and sent[3].usage_ids[1] == "quota")
assert(commands.popup.usage_ids[1] == "quota")
local pending = assert(commands.entries[1])
assert(pending.status == "pending" and sent[4].trigger == "manual")
assert(sent[4].submission_id == assert(pending.submission_id))
assert(sent[5].kind == chat.cancel_requested.kind)
local function complete(id, session, historical)
  deliver(entry(loop.request_completed {
    request_id = id, session_id = session, status = "success", answer = "final",
  }, historical))
end
complete("a", "s", true)
complete("other", "s")
complete("a", "old")
assert(frames[#frames].kind == "view")
complete("a", "s")
assert(frames[#frames].type == "turn_finished" and frames[#frames].answer == "final")
local count = #frames
complete("a", "s")
assert(#frames == count and flushes == 0)
receive { type = "attach" }
assert(frames[#frames].type == "projection" and frames[#frames].state.content == "final")
local function reported()
  local errors = {}
  for _, frame in ipairs(frames) do
    if frame.type == "error" then errors[#errors + 1] = frame.title .. ": " .. frame.message end
  end
  return errors
end
deliver(entry(chat.error_appended { title = "Turn failed", message = "its outcome says so" }))
assert(#reported() == 0, "a turn reports its own error")
deliver(entry(chat.error_appended { title = "Tool rejected", message = "no display", non_terminal = true }))
assert(#reported() == 1 and reported()[1] == "Tool rejected: no display")
do
  local shown
  local opening = require("frontend.exec").new { loop = {}, shutdown = {} }
  opening.bind(function(frame) shown = frame end)
  opening.observe(chat.error_appended { title = "Lead program failed to compile", message = "bad.mag" })
  assert(shown.type == "error" and shown.message == "bad.mag", "no turn can report why the session won't open")
  opening.observe(require("nefor.actor_protocol").handler_failed { actor = "sessions", message = "boom" })
  assert(shown.title == "Lua actor failed: sessions" and shown.message == "boom")
end
control("f", "prompt", "again")
receive { type = "shutdown" }
assert(sent[#sent].kind == chat.interrupt_all.kind and flushes == 0)
deliver(entry(loop.request_completed { request_id = "f", session_id = "s", status = "error",
  error = { code = "lead_run_ended" } }))
assert(frames[#frames].error.code == "lead_run_ended" and flushes == 1)
receive { type = "flush_received" }
assert(#exits == 0)
exec.flushed()
assert(frames[#frames].type == "flushed" and #exits == 0)
receive { type = "flush_received" }
assert(#exits == 1 and exits[1] == 0)
