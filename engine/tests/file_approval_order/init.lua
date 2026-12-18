package.path = table.concat({ ROOT .. "/examples/nefor-agent/?.lua", ROOT .. "/lua/?.lua", ROOT .. "/lua/?/init.lua",
  ROOT .. "/plugins/openai-provider/lua/?/init.lua", ROOT .. "/plugins/tool-gate/lua/?.lua", ROOT .. "/plugins/tool-gate/lua/?/init.lua", package.path }, ";")
local actor = require("core.actor")
local ncp = require("core.ncp")
ncp.set_protocol_name("fixture-config")
local example_dispatch = require("runtime.delivery-route").new {
  gate = "tool-gate", file_source = "basic-tools", graph_host = "mag",
  conversation_reader = "conversation-manager", screen = "nefor-tui",
}
function dispatch(log) example_dispatch(log) end
function invoke_from_plugin(source, payload) ncp.invoke_from_plugin(source, payload) end
actor.install()
require("libs.generic-provider").declare()
require("libs.generic-tool").declare()

local service = require("libs.conversation-manager.service").new()
local private = require("runtime.private-results").new()
local settlements = private.settlement { item_limit = require("libs.model-context-policy").item_limit }
actor.spawn(require("libs.conversation-manager.runtime").build { service = service, settlement_ingress = settlements })
local provider = require("libs.compositors.provider")
actor.spawn(provider.json_lines(provider.spawn_spec("gpt",
  { BIN .. "/mock-plugin", "--script", DIR .. "/provider.lua", "--lua-root", ROOT .. "/lua" },
  { selected_provider = function() return "gpt" end, translator = require("openai-provider").translator,
    tool_gate = "tool-gate", conversations = service:reader() })))
-- tool-gate reads `{ from, body }` lines and writes message bodies; this
-- actor carries the bus to it and publishes what it writes.
local function gate_actor(command)
  local event, envelope = require("core.event"), require("core.envelope")
  local gate
  gate = require("libs.json-lines-plugin").new {
    name = "tool-gate", command = command,
    on_ready = function() envelope.emit_as("tool-gate", nil, { kind = "tool-gate.hello" }) end,
    on_line = function(body) envelope.emit_as("tool-gate", nil, body) end,
    receive_msg = function(entry)
      if entry.origin ~= "step" or entry.historical
          or (entry.target ~= nil and entry.target ~= "tool-gate") then return end
      local ev = event.decode(entry)
      if ev and ev.decoded.type == "event" and ev.decoded.from ~= "tool-gate" then
        gate.send { from = ev.decoded.from, body = ev.body }
      end
    end,
  }
  return gate
end
actor.spawn(gate_actor({ BIN .. "/tool-gate", "--file-tool-source", "basic-tools" }))

local function emit(body)
  require("core.envelope").emit_as("test-driver", nil, body)
end
local function witness(body)
  local file = assert(io.open(DIR .. "/trace.jsonl", "a"))
  assert(file:write(nefor.json.encode(body), "\n"))
  assert(file:close())
end
local function kill()
  if CASE == "interrupt-first" then
    emit { kind = "mag.interrupt_run", terminate = true, run_id = "approval-order" }
  else
    emit { kind = "mag.kill_run", id = "kill", run_id = "approval-order" }
  end
end

local mag = require("runtime.mag-transport")({
  BIN .. "/mag-plugin", "--nodes", ROOT .. "/examples/nefor-agent/runtime/mag-nodes.json",
  "--lua-root", ROOT .. "/lua", "--tool-gate", "tool-gate", "--file-tool-source", "basic-tools",
}, {
  settlement_ingress = settlements, private_tool_transport = private.file_reply { source = "basic-tools" },
})
local delayed_approvals = {}
local canceled, detached = false, false
actor.spawn(mag)
local actions = require("libs.actions.actor").new { name = "actions", on_loss = function() end }
actor.spawn(actions)
local prepared = CASE ~= 'mixed' and CASE ~= 'read-only' and CASE ~= 'alternate-owner'
local basic = assert(require("libs.compositors.tools").basic_actor_spec {
  binary = BIN .. "/basic-tools", actions = actions, gate = "tool-gate", max_read_bytes = 1024,
  decide_write = { 'unsure', 'fixture review' }, on_capability_lost = function() end,
  prepared_writes = prepared and { cwd = nefor.engine.cwd(), decide = function() return 'unsure', 'fixture review' end } or nil,
})
-- basic-tools speaks JSON lines. The trace keeps one row per native write
-- request and per native result, named as below.
local operations = {}
local deliver = nefor.engine.deliver
nefor.engine.deliver = function(peer, payload)
  -- Hold the real verdict after MAG's log cursor advances, so both late
  -- deliveries reach the process without replaying a log position.
  if peer == 'mag' and (CASE == 'approval-first' or CASE == 'interrupt-first') and not canceled
      and nefor.json.decode(payload).body.kind == 'tool.file_allowed' then
    delayed_approvals[#delayed_approvals + 1] = payload
    return
  end
  if peer == 'basic-tools' then
    local line = nefor.json.decode(payload)
    operations[line.id] = line.operation
    if line.operation == 'write.execute' or line.operation == 'write.discard' then
      witness { kind = 'basic-tools.' .. line.operation, id = line.id }
    end
    assert(not (prepared and line.operation == 'write_file'))
  end
  return deliver(peer, payload)
end
local basic_lines, held_results = basic.from_plugin_lines, {}
local function release_results()
  basic_lines(held_results)
  held_results = {}
end
basic.from_plugin_lines = function(lines)
  for _, raw_line in ipairs(lines) do
    local line = nefor.json.decode(raw_line)
    local operation = operations[line.id]
    if operation and operation ~= 'write.prepare' and (line.output ~= nil or line.error ~= nil) then
      -- The actual native process has executed; delay only the acknowledgement.
      witness { kind = operation == 'write.execute' and 'basic-tools.write.result' or 'capability.result',
        id = line.id, output = line.output, error = line.error }
      emit { kind = "test.native_seen" }
      held_results[#held_results + 1] = raw_line
      if CASE == "after-dispatch" then kill() end
      if CASE == "settles" or CASE == "mixed" or CASE == "read-only" or detached then release_results() end
    else
      basic_lines { raw_line }
    end
  end
end
local advertised = basic.source
if CASE == "alternate-owner" then
  local tool = require("libs.tool")
  local definitions = require("libs.basic-tools").tools {
    max_read_bytes = 1024, decide_write = { "unsure", "alternate owner writes a file" },
    invoke = function(call, _, args)
      local file = assert(io.open(args.path, "w"))
      assert(file:write(args.new_string))
      assert(file:close())
      call.ok("alternate owner wrote " .. args.path)
    end,
  }
  basic.source.advertise = function() end
  advertised = tool.source { name = "alternate-files", tools = definitions }
  actor.spawn(tool.actor { source = advertised, gate = "tool-gate" })
end
actor.spawn(basic)
actor.spawn(require("runtime.mag-stock-turn")(mag.stock_node_actor, {
  catalog = require("runtime.mag-catalog")({ advertised }), settlement_ingress = settlements,
}))

local popup, ready, registered, started, killed, drained = nil, false, false, false, false, false
local mixed_first, mixed_sibling, sibling_settled
local mode_ready = CASE ~= "mixed" and CASE ~= "read-only"
local function release_invalid_edit()
  -- Deliberately settle slot 2 before even approving slot 1.
  if mixed_first and sibling_settled then
    emit { kind = "tool.permission_response", id = mixed_first.id, decision = "approve",
      args = { path = DIR .. "/edited.txt", new_string = 42 } }
    mixed_first = nil
  end
end
local source_dispatches, native_results = 0, 0
local function approve()
  emit { kind = "tool.permission_response", id = assert(popup).id, decision = "approve",
    args = { path = DIR .. "/edited.txt", old_string = "seed", new_string = "seed+edited" } }
end
local function finish()
  emit { kind = "test.finish" }
end
local function finish_cancel()
  if killed and drained and source_dispatches == (CASE == "cancel-first" and 0 or 1) and native_results == source_dispatches
      and (source_dispatches == 0 or detached) then finish() end
end
actor.spawn { name = "test-driver", receive_msg = function(entry)
  local ev = require("core.event").decode(entry)
  if not ev then return end
  local b = ev.body
  if b.kind == "mag.hello" then
    ready = true
    if not mode_ready then emit { kind = "tool-gate.set_mode", mode = MODE } end
  elseif b.kind == "tool.register" then
    for _, tool in ipairs(b.tools) do
      if tool.name == "write_file" then registered = true end
    end
  elseif b.kind == "mag.loaded" then
    emit { kind = "mag.execute", id = "execute", run_id = "approval-order", run_name = "approval-order",
      session_id = "fixture", principal = "lead", artifact = b.artifact,
      model_snapshot = { provider = "gpt", model = "gpt-test", compaction_policy = { kind = "Disabled" },
        profiles = { worker = { provider = "gpt", model = "gpt-test", compaction_policy = { kind = "Disabled" } } } } }
  elseif b.kind == "chat.tool.permission_request" then
    witness(b)
    if CASE == "mixed" then
      if b.args.path == DIR .. "/sibling.txt" then
        mixed_sibling = b.id
        emit { kind = "tool.permission_response", id = b.id, decision = "approve" }
      else
        mixed_first = b
        release_invalid_edit()
      end
    else
      popup = b
      if CASE ~= "cancel-first" then approve() end
      if CASE == "cancel-first" then kill() end
    end
  elseif b.kind == "basic-tools.file.execute" then
    if CASE == "approval-first" and not b.test_duplicate then
      local duplicate = nefor.json.decode(nefor.json.encode(b))
      duplicate.test_duplicate = true
      require("core.envelope").emit_as("mag", nil, duplicate)
    end
    if b.test_duplicate then return end
    witness(b)
    source_dispatches = source_dispatches + 1
    if not b.subscribed then emit { kind = "test.detached" } end
  elseif b.kind == "basic-tools.tool.invoke" then
    witness(b)
    source_dispatches = source_dispatches + 1
  elseif b.kind == "basic-tools.file.detach" then
    witness(b)
    emit { kind = "test.detached" }
  elseif b.kind == "test.detached" then
    detached = true
    release_results()
    finish_cancel()
  elseif b.kind == "conversation.fact.recorded" then
    if b.event.kind == "tool_result_recorded" or b.event.kind == "tool_error_recorded" then witness(b) end
  elseif b.kind == "tool.file_allowed" then
    witness(b)
    if CASE == "approval-first" or CASE == "interrupt-first" then kill() end
  elseif b.kind == "tool-gate.tool.cancel" or b.kind == "action.request"
      or b.kind == "tool-gate.tool.invoke" or b.kind == "basic-tools.tool.prepare"
      or b.kind == "alternate-files.tool.prepare" or b.kind == "alternate-files.tool.invoke"
      or b.kind == "action.result" or b.kind == require("nefor.action_protocol").pending_result_kind
      or b.kind == "tool.permission_response" or b.kind == "mag.kill_run" then
    witness(b)
  elseif b.kind == "tool.result" then
    witness(b)
    if mixed_sibling and b.id == mixed_sibling then
      sibling_settled = true
      release_invalid_edit()
    end
    if popup and b.id == popup.id and b.error == "tool invocation canceled" then
      canceled = true
      -- Duplicate allow (or stale first allow), then a gate FIFO barrier.
      approve()
      emit { kind = "tool-gate.set_mode", mode = "safe" }
    end
  elseif b.kind == "tool-gate.mode_changed" and canceled then
    drained = true
    finish_cancel()
  elseif b.kind == "tool-gate.mode_changed" and not mode_ready and b.mode == MODE then
    witness(b)
    mode_ready = true
  elseif b.kind == "mag.run_result" then
    witness(b)
    if b.status == "killed" or (CASE == "interrupt-first" and b.status == "failed") then
      killed = true
      if CASE ~= "cancel-first" then
        canceled = true
        for _, verdict in ipairs(delayed_approvals) do
          nefor.engine.deliver("mag", verdict)
          nefor.engine.deliver("mag", verdict)
        end
        delayed_approvals = {}
        approve()
        emit { kind = "tool-gate.set_mode", mode = "safe" }
      end
      finish_cancel()
    else finish() end
  elseif b.kind == "test.native_seen" then
    native_results = native_results + 1
    finish_cancel()
  elseif b.kind == "test.finish" then
    nefor.engine.exit(0)
  elseif b.kind == "actor.handler_failed" or b.kind == "mag.error" then
    witness(b)
    io.stderr:write(tostring("approval-order fixture failed") .. "\n"); nefor.engine.exit(1)
  end
  if ready and registered and mode_ready and not started then
    started = true
    emit { kind = "mag.load", id = "load", source_dir = DIR, entry = "program.mag",
      module_roots = { MAG .. "/lib", ROOT .. "/mag/lib", ROOT .. "/examples/nefor-agent/mag/lib" } }
  end
end }
