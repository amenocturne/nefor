local actor = require("core.actor")
local tool = require("libs.tool")
local validator = require("libs.tool-validator")
local json = nefor.json

function dispatch(_) end

local function publish(kind, fields)
  local body = fields or {}
  body.kind = kind
  nefor.engine.send(json.encode { type = "event", from = "mock-gate", body = body })
end

local executions, popups = {}, {}
local advertisements = 0
local function spawn_workers(register)
  local safe = { decide = "safe", describe = tool.nothing }
  register(tool.actor {
    gate = "mock-gate",
    source = tool.source { name = "source", tools = { tool.define {
      name = "count", description = "Record an execution",
      parameters = { type = "object", properties = { label = { type = "string" } }, required = { "label" } },
      display = { compact = { label = "count" }, expanded = { label = "count", fields = {} },
        result = { kind = "content", fields = {} } },
      approval = { ReadOnly = safe, Default = safe },
      prepare = tool.nothing,
      execute = function(args, call)
        executions[#executions + 1] = args.label
        call.ok(args.label)
      end,
    } } },
  })
  register(validator.build {
    classifier = "unused-in-test", classifier_args = { ReadOnly = {}, Default = {} }, command_fastpaths = {},
  })
end

local function commands(id)
  -- Deliberately no prepare: invoke is itself supported by the Lua source.
  publish("source.tool.invoke", { id = id, name = "count", args = { label = id } })
  publish("chat.tool.permission_request", { id = id, tool = "count", approval_policy = "Default" })
end

actor.install()
local original_active = true
spawn_workers(function(spec)
  local receive = spec.receive_msg
  spec.receive_msg = function(...)
    if original_active then receive(...) end
  end
  actor.spawn(spec)
end)
nefor.bus.on_event("mock-gate.tools.advertise", function() advertisements = advertisements + 1 end)
nefor.bus.on_event("chat.tool.popup_request", function(entry)
  local id = json.decode(entry.payload).body.id
  popups[#popups + 1] = id
  if #popups == 1 then publish("tool.permission_response", { id = id, approved = true }) end
end)
nefor.bus.on_event("tool.permission_response", function()
  -- Tool result and permission response have both been published and read by now.
  original_active = false
  publish("sessions.replay.start", { session_id = "test", chunk = 1 })
end)
nefor.bus.on_event("sessions.replay.start", function(entry)
  if json.decode(entry.payload).body.chunk ~= 1 then return end
  spawn_workers(actor.spawn) -- actual registration, not just a late first delivery
  commands("saved-one")
  publish("sessions.replay.end", { session_id = "test" })
  commands("between")
  publish("sessions.replay.start", { session_id = "test", chunk = 2 })
  commands("saved-two")
  publish("sessions.replay.end", { session_id = "test" })
  commands("after")
  publish("test.barrier")
end)
nefor.bus.on_event("test.barrier", function()
  -- Outputs emitted by the other subscribers are seen on the next pass.
  publish("test.report")
end)
nefor.bus.on_event("test.report", function()
  nefor.engine.deliver("observer", json.encode {
    executions = executions, popups = popups, advertisements = advertisements,
  })
end)

publish("mock-gate.hello")
commands("original")
