package.path=table.concat({ROOT.."/lua/?.lua",ROOT.."/lua/?/init.lua",ROOT.."/plugins/chatgpt-provider/lua/?.lua",ROOT.."/plugins/chatgpt-provider/lua/?/init.lua",ROOT.."/plugins/openai-provider/lua/?.lua",ROOT.."/plugins/openai-provider/lua/?/init.lua",package.path},";")
local example = ROOT .. "/examples/nefor-agent"
package.path = example .. "/?.lua;" .. example .. "/?/init.lua;" .. package.path
local actor=require("core.actor")
invoke_from_plugin_batch=actor.invoke_from_plugin_batch
actor.install()
-- A resumed case seeds its saved session before anything else reaches the log.
local resume_phase = CASE:match("^resume%-") and os.getenv("COMPACTION_TEST_PHASE") == "resume"
local resume_id, resume_sessions
if resume_phase then
  local f = assert(io.open(DIR .. "/result.json", "r"))
  local saved = nefor.json.decode(f:read("*a")); f:close()
  resume_id = require("libs.sessions").new_resume_id()
  resume_sessions = assert(require("libs.sessions").new { root = DIR .. "/sessions" })
  local opened, saved_count = resume_sessions.init_import(saved.session_id, nil, resume_id,
    require("libs.conversation-manager.runtime").validate_import)
  assert(opened)
  nefor.bus.set_resumed_predicate(function(position) return position <= saved_count end)
end
require("libs.generic-provider").declare(); require("libs.generic-tool").declare()
local compile_pressure = CASE == "compile-pressure"
local authored_cancel = CASE == "authored-cancel"
local admission_case = CASE:match("^admission%-")
local seeded_session = CASE == "seeded-session" and dofile(ROOT .. "/engine/tests/compaction_process/seeded_session.lua")
local held_ack
local service=require("libs.conversation-manager.service").new()
local private = require("runtime.private-results").new()
local settlements = private.settlement { item_limit = require("libs.model-context-policy").item_limit }
local manager = {service=service, read_imported=resume_phase or nil, resume_id=resume_id, settlement_ingress=settlements}
if seeded_session then
manager.emit = function(payload) seeded_session.observe(payload, nefor.engine.send) end
elseif CASE ~= "tool-batch" and not authored_cancel and not admission_case and not compile_pressure and not CASE:match("^resume%-") then
manager.emit = function(payload)
  local body=nefor.json.decode(payload).body
  if not held_ack and body.kind=="conversation.fact.recorded" and body.event.sequence==1 then held_ack=payload; return end
  nefor.engine.send(payload)
  if body.kind=="conversation.context.notice.accepted" or body.kind=="conversation.context.snapshot" then nefor.engine.send(payload) end
  if held_ack and body.kind=="conversation.fact.recorded" and body.event.sequence==2 then nefor.engine.send(held_ack); held_ack=nil end
end
end
actor.spawn(require("libs.conversation-manager.runtime").build(manager))
local provider=require("libs.compositors.provider")
-- The mock speaks JSON lines whichever provider's translator it stands in for.
actor.spawn(provider.json_lines(provider.spawn_spec("gpt",{BIN.."/mock-plugin","--script",DIR.."/provider.lua","--lua-root",ROOT.."/lua"},{selected_provider=function() return "gpt" end,translator=require(CASE=="unsupported" and "openai-provider" or "chatgpt-provider").translator,tool_gate="tool-gate",conversations=service:reader()})))
local tool=require("libs.tool")
local first_call
local function echo(_, call)
  if CASE ~= "tool-batch" then call.ok("sibling done"); return end
  if not first_call then first_call = call; return end
  call.ok("second reply")
  first_call.ok("first reply")
  first_call = nil
end
local function definition(name, description, decide, execute)
  return tool.define {
    name = name, description = description, permission = "ReadOnly",
    approval = { ReadOnly = { decide = decide, describe = tool.nothing },
      Default = { decide = decide, describe = tool.nothing } },
    parameters = { type = "object", properties = {}, additionalProperties = false },
    display = { compact = { label = name }, expanded = { label = name, fields = nefor.json.mark_array({}) },
      result = { kind = "content", fields = nefor.json.mark_array({}) } },
    prepare = tool.nothing, execute = execute,
  }
end
local definitions = { definition("echo", "Deterministic sibling", "safe", echo) }
if authored_cancel then
  -- The unmodified lead graph declares the full lead scope. No file or
  -- workflow actions are available in this cancellation fixture.
  local file = assert(io.open(example .. "/mag/lib/nefor/toolsets.json", "r"))
  local scope = nefor.json.decode(file:read("*a")).lead
  file:close()
  for _, name in ipairs(scope.tools) do
    definitions[#definitions + 1] = definition(name, "Unavailable in this fixture",
      { "denied", "No lead actions in this fixture" }, function() error("unexpected lead action") end)
  end
end
local source = tool.source { name = "test-tools", tools = definitions }
actor.spawn(tool.actor { gate = "tool-gate", source = source })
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
actor.spawn(gate_actor({ BIN .. "/tool-gate" }))
local mag = require("runtime.mag-transport")({
  BIN .. "/mag-plugin", "--nodes", example .. "/runtime/mag-nodes.json",
  "--lua-root", ROOT .. "/lua", "--tool-gate", "tool-gate",
}, {
  settlement_ingress = settlements, private_tool_transport = private.file_reply { source = source.name },
})
actor.spawn(mag)
local nudges = require("runtime.mag-nudges")
actor.spawn(mag.stock_node_actor(nudges, nil, nudges.accepts))
actor.spawn(require("runtime.mag-stock-turn")(mag.stock_node_actor, {
  projection = require("libs.model-context").new(require("libs.model-context-policy")), catalog = require("runtime.mag-catalog")({ source }), settlement_ingress = settlements, listen_private = mag.listen_private,
}))
actor.spawn(require("runtime.mag-node")(require("runtime.mag-options")))
if authored_cancel then return dofile(ROOT .. "/engine/tests/compaction_process/authored-cancel.lua") end
if compile_pressure then return dofile(ROOT .. "/engine/tests/compaction_process/compile-pressure.lua") end
if admission_case then
  local start = dofile(ROOT .. "/engine/tests/compaction_process/admission.lua")
  return start(service)
end
if seeded_session then return seeded_session.start(service:reader()) end
if CASE:match("^resume%-") then
  return dofile(ROOT .. "/engine/tests/compaction_process/seeded_session.lua").start(service:reader(), resume_sessions, resume_id)
end
local events={}
local kill_sent=false
local saved_result
local replay_conversation

local function emit(body) nefor.engine.send(nefor.json.encode{type="event",from="test-driver",ts=nefor.engine.now(),body=body}) end
actor.spawn{name="test-driver",receive_msg=function(entry)
  local env=nefor.json.decode(entry.payload); local b=env.body
  if type(b)~="table" then return end
  events[#events+1]={from=entry.origin,body=b}
  local f=assert(io.open(DIR.."/trace.jsonl","a")); f:write(nefor.json.encode(events[#events]),"\n"); f:close()
  if b.kind=="mag.hello" then
    emit{kind="mag.load",id="load",source_dir=DIR,entry="program.mag",module_roots={MAG .. "/lib", ROOT.."/mag/lib",ROOT.."/examples/nefor-agent/mag/lib"}}
  elseif b.kind=="mag.loaded" then
    local policy=not (CASE=="disabled" or CASE=="unsupported") and {soft_percent=60,step_percent=10,hard_percent=90} or {kind="Disabled"}
    emit{kind="mag.execute",id="execute",run_id="acceptance",run_name="acceptance",session_id="test-session",principal="lead",artifact=b.artifact,model_snapshot={provider="gpt",model="gpt-test",compaction_policy={kind="Disabled"},profiles={worker={provider="gpt",model="gpt-test",compaction_policy=policy}}}}
  elseif CASE=="cancel" and b.kind=="conversation.context.compact.accepted" and not kill_sent then
    kill_sent=true; emit{kind="mag.kill_run",id="kill",run_id="acceptance"}
  elseif b.kind=="mag.run_result" or b.kind=="mag.error" then
    if CASE=="soft" and b.kind=="mag.run_result" and b.status=="completed"
        and b.result and b.result.value and b.result.value.constructor=="Ok" then
      saved_result=b
      local function session_control(kind, from_resume)
        nefor.engine.send(nefor.json.encode{type="event",from="sessions",ts=nefor.engine.now(),body={
          kind=kind,session_id="replayed",producer_id="test-driver",resume_id="fixture-opening",from_resume=from_resume,
        }})
      end
      -- A new opening refolds the recorded facts and reaches the same compaction state.
      session_control("sessions.session_start",true)
      local replay_facts={}
      for _,e in ipairs(events) do
        if e.body.kind=="conversation.fact.recorded" then replay_facts[#replay_facts+1]=e.body end
      end
      table.sort(replay_facts,function(left,right) return left.event.sequence<right.event.sequence end)
      for _,fact in ipairs(replay_facts) do
        replay_conversation=fact.event.conversation_id
        nefor.engine.send(nefor.json.encode{type="event",from="conversation-manager",ts=nefor.engine.now(),body=fact})
      end
      session_control("sessions.resume_done")
      emit{kind="test.replay.done"}
      return
    end
    local out=assert(io.open(DIR.."/result.json","w")); out:write(nefor.json.encode{events=events,result=b}); out:close()
    nefor.engine.exit(0)
  elseif b.kind=="test.replay.done" then
    local context=assert(service:reader():context(replay_conversation,{provider="gpt",model="gpt-test"}))
    assert(context.compaction and context.policy_state.epoch_id==context.compaction.request_id)
    assert(context.pending_compaction==nil)
    local out=assert(io.open(DIR.."/result.json","w")); out:write(nefor.json.encode{events=events,result=saved_result,replayed_context=context}); out:close()
    nefor.engine.exit(0)
  end
end}
