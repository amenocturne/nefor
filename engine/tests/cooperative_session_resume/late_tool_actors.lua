local actor = require("core.actor")
local tool = require("libs.tool")
local validator = require("libs.tool-validator")
local workflow = require("libs.lead-workflow")
local json = nefor.json

function dispatch(_) end

local function publish(kind, fields)
  local body = fields or {}
  body.kind = kind
  nefor.engine.send(json.encode { type = "event", from = "mock-gate", body = body })
end

local function session_control(kind, fields)
  local body = fields or {}
  body.kind = "sessions." .. kind
  body.session_id, body.producer_id, body.resume_id = "test", "fixture-producer", "fixture-opening"
  nefor.engine.send(json.encode { type = "event", from = "sessions", body = body })
end

local executions, popups = {}, {}
local advertisements, workflow_advertisements = 0, 0
local workflow_preparations, workflow_results = {}, {}
local original_path = nefor.fs.data_root() .. "/sessions/test/mag/lead/workflow-original.mag"
local function spawn_workers(register)
  local safe = { decide = "safe", describe = tool.nothing }
  register(tool.actor {
    gate = "mock-gate",
    source = tool.source { name = "source", tools = { tool.define {
      name = "count", description = "Record an execution",
      parameters = { type = "object", properties = { label = { type = "string" } }, required = { "label" } },
      display = { compact = { label = "count" }, expanded = { label = "count", fields = {} },
        result = { kind = "content", fields = {} } },
      permission = "ReadOnly",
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
  local function unexpected() error("unexpected agentic-loop call") end
  register(assert(workflow.new {
    tool_gate = "mock-gate",
    sessions_root = nefor.fs.data_root() .. "/sessions",
    current_session_id = function() return "test" end,
    decide_capability = unexpected,
    resolve_model_snapshot = unexpected,
    agentic_loop = setmetatable({ current_request_ids = function() return {} end }, {
      __index = function() return unexpected end,
    }),
  }))
end

local function commands(id)
  -- Deliberately no prepare: invoke is itself supported by the Lua source.
  publish("source.tool.invoke", { id = id, name = "count", args = { label = id } })
  publish("chat.tool.permission_request", { id = id, tool = "count", approval_policy = "Default" })
end

local function workflow_call(id)
  publish("lead-workflow.tool.prepare", { id = id, name = "mag-write-file", approval_policy = "Default",
    args = { file = id .. ".mag", new_string = id } })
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
nefor.bus.on_event("mock-gate.tools.advertise", function(entry)
  if json.decode(entry.payload).from == "lead-workflow" then
    workflow_advertisements = workflow_advertisements + 1
  else
    advertisements = advertisements + 1
  end
end)
nefor.bus.on_event("tool.prepared", function(entry)
  local body = json.decode(entry.payload).body
  workflow_preparations[#workflow_preparations + 1] = body.id
  if #workflow_preparations == 1 or body.id == "workflow-live" then
    publish("lead-workflow.tool.invoke", { id = body.id, name = "mag-write-file",
      args = { file = body.id .. ".mag", new_string = body.id } })
  end
end)
nefor.bus.on_event("tool.result", function(entry)
  local env = json.decode(entry.payload)
  if env.from ~= "lead-workflow" then return end
  local body = env.body
  workflow_results[#workflow_results + 1] = { id = body.id, success = body.error == nil }
  if #workflow_results == 1 then
    local file = assert(io.open(original_path, "r"))
    assert(file:read("*a") == "workflow-original")
    file:close()
    file = assert(io.open(original_path, "w"))
    assert(file:write("updated after settlement"))
    assert(file:close())
    commands("original")
  end
  if body.id == "workflow-live" then publish("test.report") end
end)
nefor.bus.on_event("chat.tool.popup_request", function(entry)
  local id = json.decode(entry.payload).body.id
  popups[#popups + 1] = id
  if #popups == 1 then publish("tool.permission_response", { id = id, approved = true }) end
end)
nefor.bus.on_event("tool.permission_response", function()
  -- Tool result and permission response have both been published and read by now.
  original_active = false
  session_control("session_start", { from_resume = true })
  session_control("replay.start", { chunk = 1 })
end)
nefor.bus.on_event("sessions.replay.start", function(entry)
  if json.decode(entry.payload).body.chunk ~= 1 then return end
  spawn_workers(actor.spawn) -- actual registration, not just a late first delivery
  commands("saved-one")
  session_control("replay.end")
  commands("between")
  session_control("replay.start", { chunk = 2 })
  commands("saved-two")
  session_control("replay.end")
  commands("after")
  workflow_call("workflow-live")
end)
nefor.bus.on_event("test.report", function()
  local file = assert(io.open(original_path, "r"))
  local original_content = file:read("*a")
  file:close()
  nefor.engine.deliver("observer", json.encode {
    executions = executions, popups = popups, advertisements = advertisements,
    workflow_preparations = workflow_preparations, workflow_results = workflow_results,
    workflow_advertisements = workflow_advertisements,
    original_content = original_content,  })
end)

publish("mock-gate.hello")
workflow_call("workflow-original")
