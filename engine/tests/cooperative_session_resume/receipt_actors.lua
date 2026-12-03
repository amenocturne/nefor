local actor = require("core.actor")
local ncp = require("core.ncp")
local envelope = require("core.envelope")
local manager = require("libs.conversation-manager.runtime")
local route_module = require("config.file-approval-route")
local route = route_module.predicate("tool-gate", "basic-tools")
local bridge = require("libs.compositors.chat_bridge")
local prepare = bridge.prepare_wires(route)
local wires, ordered = {}, {}
local journal = nefor.fs.data_root() .. "/expected-wire.jsonl"
local receipts = require("libs.sessions.replay-receipts").new(function(admit)
  local writer = require("libs.conversation-manager.service").new():writer()
  return manager.prepare_cooperative_step(writer, nefor.engine.now, admit)
end, function()
  local admit = prepare()
  return function(payload, target, derived, check)
    local wire = admit(payload, target, derived, check)
    if wire then wires[payload] = wire end
    return wire
  end
end)
local projection = require("libs.conversation-manager.projection")
local wire_change = projection.wire_change
local projecting_live = false
projection.wire_change = function(...)
  local change = wire_change(...)
  if projecting_live and reject_kind == "projection-bytes" then
    change.fixture_different = true
  elseif projecting_live and reject_kind == "projection-error" then
    error("fixture projection encoder failed")
  end
  return change
end
local indexed = nefor.engine.try_send_indexed
local encode = bridge.encode_event
local admitted = {}
-- Preparation uses the real encoder. Egress must consume those bytes, not
-- encode the same envelope again (even if re-encoding happens to be stable).
bridge.encode_event = function(env)
  local wire = encode(env)
  assert(not admitted[wire], "re-encoded an admitted occurrence")
  return wire
end
local session_id = "cooperative-resume"
nefor.engine.try_send_indexed = function(payload, target)
  local body = nefor.json.decode(payload).body
  if reject_kind == body.kind then
    reject_kind = nil
    return nil, { code = "fixture_rejected", message = "synthetic post-admission rejection" }
  end
  local index, failure = indexed(payload, target)
  if index and body.kind == "sessions.session_start" and body.from_resume then projecting_live = true end
  local wire = wires[payload]
  if index and wire then
    for _, value in pairs(wire) do if value then admitted[value] = true end end
    ordered[#ordered + 1] = wire
  end
  return index, failure
end
local sessions = assert(require("libs.sessions").new {
  root = nefor.fs.data_root() .. "/sessions", replay_receipts = receipts,
  validate_resume = manager.validate_import,
})
dispatch = route_module.dispatch(route, nil, receipts)
invoke_from_plugin = ncp.invoke_from_plugin
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch
actor.install()
actor.spawn(sessions)
actor.spawn(manager.build { replay_receipts = receipts })
actor.spawn(bridge.spawn_spec({ "nefor-tui" }, nil, receipts))
-- Exercise real provider egress history filtering with a local translator at
-- the final mock endpoint; no provider process or external call is needed.
local provider_calls = 0
actor.spawn(assert(require("libs.compositors.provider").spawn_spec("fixture-provider", { "fixture-provider" }, {
  own_history = true,
  selected_provider = function() return "fixture-provider" end,
  translator = function()
    return { kinds = {}, inbound = function(env)
      if env.body.kind == "fixture.provider.request" then return env.body end
    end, deliver = function() provider_calls = provider_calls + 1 end }
  end,
})))
local tool = require("libs.tool")
local tool_calls = 0
local safe = { decide = "safe", describe = tool.nothing }
actor.spawn(tool.actor {
  gate = "fixture-gate",
  source = tool.source { name = "fixture-tool", tools = { tool.define {
    name = "count", description = "Count a fixture call",
    parameters = { type = "object", properties = {} },
    display = { compact = { label = "count" }, expanded = { label = "count", fields = {} },
      result = { kind = "content", fields = {} } },
    permission = "ReadOnly", approval = { ReadOnly = safe, Default = safe }, prepare = tool.nothing,
    execute = function(_, call) tool_calls = tool_calls + 1; call.ok("counted") end,
  } } },
})

local function send(kind)
  envelope.emit_as("fixture", nil, { kind = kind })
end
local prompts = 0
require("frontend.resume_prompt").install({ session_id = session_id, producer_id = sessions.producer_id(),
  request_id = "startup-request", resume_id = "startup-opening" }, sessions.ready, function()
  prompts = prompts + 1
end)
nefor.bus.on_event("fixture.begin", function() sessions.resume(session_id, true, "startup-request", "startup-opening") end)
local failed = false
nefor.bus.on_event("sessions.session_start", function(entry)
  local body = nefor.json.decode(entry.payload).body
  if failed and body.session_id ~= session_id then
    assert(sessions.ready(), "recovery must open a new writer")
    send("fixture.recovered")
  end
end)
local function checkpoint()
  assert(prompts == (failed and 0 or 1), "startup prompt only follows matching replay success")
  local file = assert(io.open(journal, "w"))
  for _, wire in ipairs(ordered) do assert(file:write(nefor.json.encode(wire), "\n")) end
  assert(file:close())
  send("fixture.checkpoint")
  envelope.emit_as("fixture", nil, { kind = "fixture.provider.request", id = "live" })
  envelope.emit_as("fixture-gate", nil, {
    kind = "fixture-tool.tool.invoke", id = "live", name = "count", args = {},
  })
  nefor.engine.defer(function()
    envelope.emit_as("fixture", nil, { kind = "fixture.counters", provider = provider_calls, tool = tool_calls })
  end)
end
nefor.bus.on_event("sessions.transition_failed", function()
  failed = true
  assert(not sessions.ready(), "failed reconstruction must not make its writer ready")
  checkpoint()
end)
nefor.bus.on_event("sessions.resume_done", checkpoint)
sessions.init()
send("fixture.prefix")
