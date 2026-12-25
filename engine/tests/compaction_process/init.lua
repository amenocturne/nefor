package.path=table.concat({ROOT.."/lua/?.lua",ROOT.."/lua/?/init.lua",package.path},";")
local example = ROOT .. "/examples/nefor-agent"
package.path = example .. "/?.lua;" .. example .. "/?/init.lua;" .. package.path
local actor=require("core.actor")
local resume_phase = CASE:match("^resume%-") and os.getenv("COMPACTION_TEST_PHASE") == "resume"
local opening, resume_sessions, saved_session_id
if resume_phase then
  local f = assert(io.open(DIR .. "/result.json", "r"))
  local saved = nefor.json.decode(f:read("*a")); f:close()
  saved_session_id = saved.session_id
  resume_sessions = assert(require("libs.sessions").new { root = DIR .. "/sessions" })
  opening = assert(resume_sessions.open_saved(saved.session_id,
    require("libs.conversation-manager.runtime").validate_import))
end
actor.install(opening and opening.rows)
local compile_pressure = CASE == "compile-pressure"
local authored_cancel = CASE == "authored-cancel"
local admission_case = CASE:match("^admission%-")
local seeded_session = CASE == "seeded-session" and dofile(ROOT .. "/engine/tests/compaction_process/seeded_session.lua")
local store=require("libs.conversation-manager").new()
local settlements = require("libs.conversation-manager.settlement-ingress").new()
local manager = {store=store, settlement_ingress=settlements}
if seeded_session then
manager.emit = function(payload) seeded_session.observe(payload, nefor.engine.send) end
end
actor.spawn(require("libs.conversation-manager.runtime").build(manager))
-- The provider, and a line in the file of its requests for every compaction it was told to stop.
actor.spawn(require("libs.compositors.provider").new("gpt", function(hooks)
  local options = dofile(ROOT .. "/engine/tests/compaction_process/provider.lua")
  options.name, options.on_ready, options.on_exit = "gpt", hooks.on_ready, hooks.on_exit
  local client = require("libs.mock-provider").start(options)
  local compact = client.compact
  client.compact = compact and function(...)
    local running = compact(...)
    return { cancel = function()
      local file = assert(io.open(DIR .. "/native.jsonl", "a"))
      file:write(nefor.json.encode { kind = "cancel" }, "\n")
      file:close()
      running.cancel()
    end }
  end
  return client
end, { conversations = require("libs.provider-history").new() }))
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
      if entry.origin ~= "step"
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
local mag = require("nodes.mag_process")({
  BIN .. "/mag-plugin", "--nodes", example .. "/nodes/declarations.json",
  "--tool-gate", "tool-gate",
}, settlements, require("libs.private-bodies").new())
local pressure_exit
if compile_pressure then mag.on_exit = function(code) pressure_exit(code) end end
actor.spawn(mag)
for _, node in ipairs(require("nodes")(mag, "actions", require("nodes.turn.tools").registered({ source }),
    { result_bytes = 32768, round_bytes = 98304, invalid_answers = 5 })) do
  actor.spawn(node)
end
-- The tests start on `fixture.ready`: MAG takes work, and the tool gate knows the tools
-- above. Until then it answers a call with "unknown tool".
local function announce_ready()
  local mag_ready, tools_ready, announced = false, false, false
  actor.spawn { name = "readiness", receive_msg = function(entry)
    local body = nefor.json.decode(entry.payload).body
    if announced or type(body) ~= "table" then return end
    if body.kind == "mag.hello" then
      mag_ready = true
    elseif body.kind == "tool.register" then
      for _, registered in ipairs(body.tools) do
        if registered.name == "echo" then tools_ready = true end
      end
    end
    if mag_ready and tools_ready then
      announced = true
      require("core.envelope").emit_as("readiness", nil, { kind = "fixture.ready" })
    end
  end }
end
announce_ready()
if authored_cancel then return dofile(ROOT .. "/engine/tests/compaction_process/authored-cancel.lua") end
if compile_pressure then
  pressure_exit = dofile(ROOT .. "/engine/tests/compaction_process/compile-pressure.lua")
  return
end
if admission_case then
  local start = dofile(ROOT .. "/engine/tests/compaction_process/admission.lua")
  return start(store)
end
if seeded_session then return seeded_session.start(store) end
if CASE:match("^resume%-") then
  return dofile(ROOT .. "/engine/tests/compaction_process/seeded_session.lua").start(
    store,
    resume_sessions,
    opening,
    saved_session_id
  )
end
local events={}
local kill_sent=false
local rows={}
-- A cancelled run is over before its compaction has been recorded as interrupted.
local held_result=nil
local compaction_failed=false

local function emit(body) nefor.engine.send(nefor.json.encode{type="event",from="test-driver",ts=nefor.engine.now(),body=body}) end
actor.spawn{name="test-driver",receive_msg=function(entry)
  local env=nefor.json.decode(entry.payload); local b=env.body
  if type(b)~="table" then return end
  rows[#rows+1]=entry
  events[#events+1]={from=entry.origin,body=b}
  local f=assert(io.open(DIR.."/trace.jsonl","a")); f:write(nefor.json.encode(events[#events]),"\n"); f:close()
  if CASE=="cancel" then
    if b.kind=="mag.run_result" then held_result=b end
    if b.kind=="conversation.fact.recorded" and b.event.kind=="context_compaction_failed" then compaction_failed=true end
    if held_result and compaction_failed then
      b,held_result=held_result,nil
    elseif b==held_result then
      return
    end
  end
  if b.kind=="fixture.ready" then
    emit{kind="mag.load",id="load",source_dir=DIR,entry="program.mag",module_roots={MAG .. "/lib", ROOT.."/mag/lib",ROOT.."/examples/nefor-agent/mag/lib"}}
  elseif b.kind=="mag.loaded" then
    local policy=not (CASE=="disabled" or CASE=="unsupported") and {soft_percent=60,step_percent=10,hard_percent=90} or {kind="Disabled"}
    emit{kind="mag.execute",id="execute",run_id="acceptance",run_name="acceptance",session_id="test-session",principal="lead",artifact=b.artifact,model_snapshot={provider="gpt",model="gpt-test",compaction_policy={kind="Disabled"},profiles={worker={provider="gpt",model="gpt-test",compaction_policy=policy}}}}
  elseif CASE=="cancel" and b.kind=="conversation.context.compact.accepted" and not kill_sent then
    kill_sent=true; emit{kind="mag.kill_run",id="kill",run_id="acceptance"}
  elseif b.kind=="mag.run_result" or b.kind=="mag.error" then
    if CASE=="soft" then
      -- A provider that reads what was said reaches the same compaction.
      local reopened,conversation=require("libs.provider-history").new(),nil
      for _,row in ipairs(rows) do
        reopened.observe(row,true)
        local body=nefor.json.decode(row.payload).body
        if body.kind=="conversation.fact.recorded" then conversation=body.event.conversation_id end
      end
      local context=assert(reopened:context(conversation,{provider="gpt",model="gpt-test"}))
      assert(context.compaction and context.policy_state.epoch_id==context.compaction.request_id)
      assert(context.pending_compaction==nil)
    end
    local out=assert(io.open(DIR.."/result.json","w")); out:write(nefor.json.encode{events=events,result=b}); out:close()
    nefor.engine.exit(0)
  end
end}
