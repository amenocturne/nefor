local actor = require("core.actor")
local function emit(body)
  nefor.engine.send(nefor.json.encode{type="event",from="test-driver",ts=nefor.engine.now(),body=body})
end
local roots = {ROOT.."/mag/lib", ROOT.."/examples/nefor-agent/mag/lib"}
local events = {}
local assistant_id
local function finish(result, code)
  local f = assert(io.open(DIR.."/result.json", "w"))
  f:write(nefor.json.encode{events=events,result=result}); f:close()
  nefor.engine.shutdown{code=code,reason="compile pressure fixture complete",grace_ms=1000}
end

actor.spawn{name="test-driver",receive_msg=function(entry)
  local env = nefor.json.decode(entry.payload)
  local b = env.body
  if type(b) ~= "table" then return end
  local kind = b.kind
  if kind == "conversation.provider.event" then
    -- Keep only the identity, event, and text; the terminal graph result is recorded separately.
    events[#events+1] = {from=env.from,body={kind=kind,request_id=b.request_id,event=b.event,text=b.text}}
  elseif kind == "conversation.fact.recorded" and b.event.kind == "message_started" and b.event.role == "assistant" then
    assert(not assistant_id, "duplicate assistant message")
    assistant_id = b.event.message_id
  elseif kind == "conversation.fact.recorded" and b.event.kind == "content_chunk_appended" then
    if b.event.message_id ~= assistant_id or b.event.chunk.kind ~= "text" then return end
    events[#events+1] = {from=env.from,body={kind=kind,event=b.event}}
  elseif kind == "mag.pong" or kind == "mag.error" or kind == "mag.loaded" or kind == "mag.run_result"
      or kind == "conversation.provider.invoke.request" or kind == "engine.plugin_transport_failed" then
    events[#events+1] = {from=env.from,body=b}
  end

  if kind == "mag.hello" then
    emit{kind="mag.load",id="initialize",source_dir=DIR,entry="program.mag",module_roots=roots}
  elseif kind == "mag.loaded" and b.in_reply_to == "initialize" then
    emit{kind="mag.execute",id="execute",run_id="pressure",run_name="pressure",session_id="test-session",principal="lead",artifact=b.artifact,model_snapshot={provider="gpt",model="gpt-test",compaction_policy={kind="Disabled"},profiles={worker={provider="gpt",model="gpt-test",compaction_policy={kind="Disabled"}}}}}
  elseif kind == "conversation.provider.invoke.request" then
    emit{kind="mag.build",id="held-build",project_root=DIR,entry="program.mag",module_roots=roots,cache_dir=DIR.."/cache",no_cache=true}
    emit{kind="mag.build",id="sibling-build",project_root=DIR.."/sibling",entry="program.mag",module_roots=roots,cache_dir=DIR.."/cache",no_cache=true}
    emit{kind="mag.load",id="sibling-load",source_dir=DIR,entry="program.mag",module_roots=roots}
    emit{kind="mag.ping",id="during-build"}
  elseif kind == "mag.run_result" and b.in_reply_to == "execute" then
    -- Rust will not close the FIFO writer until it sees this terminal result.
    assert(io.open(DIR.."/provider-settled", "w")):close()
  elseif kind == "mag.loaded" and b.in_reply_to == "sibling-load" then
    emit{kind="mag.load",id="broken-load",source_dir=DIR,entry="broken.mag",module_roots=roots}
  elseif kind == "mag.error" then
    finish(b, b.in_reply_to == "broken-load" and 0 or 1)
  elseif kind == "engine.plugin_transport_failed" and b.plugin == "mag" then
    finish(b, 1)
  end
end}
