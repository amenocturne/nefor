local actor = require("core.actor")
local json = nefor.json

function dispatch(_) end

local function publish(kind, body)
  body = body or {}
  body.kind = kind
  nefor.engine.send(json.encode { type = "event", from = "test", body = body })
end

local root = nefor.fs.data_root() .. "/sessions"
local sessions = assert(require("libs.sessions").new { root = root })
local loop = assert(require("libs.agentic-loop").new {
  current_session_id = sessions.current_id, sessions_root = root,
  cancel_workflow_request = function() end,
  provider = "mock-provider", tool_gate = "mock-gate", login_message = "unused",
  lead_program = { source_dir = root, entry = "unused.mag" },
  resolve_provider_readiness = function() return { status = "unavailable" } end,
})
local conversation = require("libs.conversation-manager.runtime").build()
local function provider_request(id)
  publish("conversation.provider.invoke.request", {
    request_id = id, conversation_id = "saved-conversation", provider = "mock-provider",
  })
end
local function submit(id)
  publish("chat.input.submit", { submission_id = id, text = id })
end

local invocations, flushes = {}, {}
nefor.bus.on_event("conversation.provider.invoke", function(entry)
  invocations[#invocations + 1] = json.decode(entry.payload).body.request_id
end)
nefor.bus.on_event("sessions.flush_done", function(entry)
  flushes[#flushes + 1] = json.decode(entry.payload).body.request_id
end)
nefor.bus.on_event("test.attach", function()
  actor.spawn(sessions)
  actor.spawn(conversation)
  actor.spawn(loop)
  provider_request("live")
  publish("sessions.flush_request", { request_id = "live" })
  publish("test.test_old_submission")
end)
nefor.bus.on_event("test.test_old_submission", function()
  local old_accepted = loop.interrupt_request("old")
  submit("live")
  publish("test.barrier")
  nefor.bus.on_event("test.report", function()
    nefor.engine.deliver("observer", json.encode {
      invocations = invocations, flushes = flushes,
      old_accepted = old_accepted, live_accepted = loop.interrupt_request("live"),
    })
  end)
end)
nefor.bus.on_event("test.barrier", function() publish("test.report") end)

actor.install()
publish("sessions.replay.start")
publish("conversation.fact.recorded", { event = {
  kind = "created", event_id = "saved-created", conversation_id = "saved-conversation", sequence = 1,
} })
publish("sessions.replay.end")
provider_request("old")
publish("sessions.flush_request", { request_id = "old" })
submit("old")
publish("test.attach")
