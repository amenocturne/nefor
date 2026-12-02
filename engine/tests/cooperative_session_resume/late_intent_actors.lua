local actor = require("core.actor")
local json = nefor.json

function dispatch(_) end

local function publish(kind, body)
  body = body or {}
  body.kind = kind
  nefor.engine.send(json.encode { type = "event", from = "test", body = body })
end

local function session_control(kind, fields)
  local body = fields or {}
  body.kind = "sessions." .. kind
  body.session_id, body.producer_id, body.resume_id = "test", "fixture-producer", "fixture-opening"
  nefor.engine.send(json.encode { type = "event", from = "sessions", body = body })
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

local function exchange_usage(id)
  local ids = {"test/limiter"}
  local values = {{usage_id = ids[1], usage = {kind = "free"}}}
  publish("conversation.usage.query", {request_id = id, usage_ids = ids})
  publish("conversation.usage.subscribe", {subscription_id = id, usage_ids = ids})
  publish("conversation.usage.snapshot.reported", {request_id = id, values = values})
  publish("conversation.usage.update.reported", {subscription_id = id, values = values})
end

local invocations, flushes = {}, {}
local usage_snapshots, usage_updates, usage_rejections = {}, {}, 0
nefor.bus.on_event("conversation.usage.snapshot", function(entry)
  usage_snapshots[#usage_snapshots + 1] = json.decode(entry.payload).body.request_id
end)
nefor.bus.on_event("conversation.usage.update", function(entry)
  usage_updates[#usage_updates + 1] = json.decode(entry.payload).body.subscription_id
end)
nefor.bus.on_event("conversation.usage.publish.rejected", function()
  usage_rejections = usage_rejections + 1
end)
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
  exchange_usage("live")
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
      usage_snapshots = usage_snapshots, usage_updates = usage_updates, usage_rejections = usage_rejections,
      old_accepted = old_accepted, live_accepted = loop.interrupt_request("live"),
    })
  end)
end)
nefor.bus.on_event("test.barrier", function() publish("test.report") end)

actor.install()
session_control("session_start", { from_resume = true })
session_control("replay.start")
publish("conversation.fact.recorded", { event = {
  kind = "created", event_id = "saved-created", conversation_id = "saved-conversation", sequence = 1,
} })
session_control("replay.end")
publish("conversation.usage.expose", {usage_ids = {"test/limiter"}})
exchange_usage("old")
provider_request("old")
publish("sessions.flush_request", { request_id = "old" })
submit("old")
publish("test.attach")
