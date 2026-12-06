local name = PROVIDER_NAME or "gpt"
local count = 0
local model = "gpt-test"
local fresh_prompt = "Human input after cancelling automatic compaction"
local fresh_checkpoint = "fresh-authored-compaction-for-human-prompt"
local latest_frozen_user = {}

local function witness(kind, body)
  local f=assert(io.open(DIR.."/native.jsonl","a")); f:write(nefor.json.encode{kind=kind,body=body},"\n"); f:close()
end
local function event(id, event_name, fields)
  fields = fields or {}
  fields.request_id=id; fields.event=event_name; fields.provider=name; fields.model=model
  nefor.emit_raw(name..".completion.event",fields)
end
nefor.on_ready_ok(function() nefor.emit_raw(name..".hello",{}) end)
nefor.on(name..".models.list_requested",function()
  local models, windows, limits = {"gpt-test"}, { ["gpt-test"]=100 }, { ["gpt-test"]=1000 }
  if CASE == "tool-batch" then
    models[2], windows["gpt-changed"], limits["gpt-changed"] = "gpt-changed", 100, 1000
  end
  nefor.emit_raw(name..".models.listed", {models=models,context_windows=CASE=="missing" and {} or windows,max_context_windows=limits})
end)
nefor.on(name..".completion.request",function(body)
count=count+1
  witness("request",{count=count,request=body})
  local id=body.request_id
  if CASE == "compile-pressure" then
    local deadline = os.time() + 15
    repeat
      local release = io.open(DIR.."/stream-provider", "r")
      if release then release:close(); break end
      assert(os.time() < deadline, "compiler did not open the project FIFO")
      nefor.sleep(10)
    until false
    local answer = {}
    for i = 1, 1600 do
      answer[i] = string.format("%04d:", i) .. string.rep("x", 256) .. "\n"
      event(id, "text_delta", {text=answer[i]})
      if i % 8 == 0 then nefor.sleep(10) end
    end
    event(id, "completed", {result={text=table.concat(answer),finish_reason="stop"}})
    return
  end
  if CASE == "authored-cancel" then
    if count == 1 then
      event(id, "usage", {latest_response_usage={kind="completed_response",total_tokens=95,response_id="seed"}})
      event(id, "response_completed", {response_id="seed"})
      event(id, "text_delta", {text="seed answer"})
      event(id, "completed", {result={text="seed answer",finish_reason="stop"}})
    elseif count == 2 then
      local context = body.conversation_context or {}
      local compact = context.compaction or {}
      local artifact = (compact.checkpoint or {}).artifact or {}
      local item = (artifact.items or {})[1] or {}
      if item.encrypted_content ~= fresh_checkpoint then
        event(id, "error", {message="fresh human prompt did not reach the native provider via its new checkpoint"})
        return
      end
      event(id, "text_delta", {text="Fresh answer after hard-compaction cancellation"})
      event(id, "completed", {result={text="Fresh answer after hard-compaction cancellation",finish_reason="stop"}})
    else
      event(id, "error", {message="cancelled compaction unexpectedly restarted an old generation"})
    end
    return
  end
  if CASE == "tool-batch" then
    model = body.model
    if count == 2 then
      event(id, "completed", {result={finish_reason="tool_calls",tool_calls={
        {id="first",name="echo",arguments={}},
        {id="second",name="echo",arguments={}},
        {id="rejected",name="not_in_scope",arguments={}},
      }}})
    else
      event(id, "completed", {result={text="mock answer",finish_reason="stop"}})
    end
    return
  end
  if CASE:match("^admission%-") or CASE == "large-session" or CASE:match("^resume%-") then
    local answer = RESUME_ANSWERS and assert(RESUME_ANSWERS[count]) or "mock answer"
    event(id,"completed",{result={text=answer,finish_reason="stop"}})
    return
  end
  if count==1 then
    event(id,"usage",{latest_response_usage={kind="completed_response",total_tokens=CASE=="hard" and 95 or 65,response_id="round1"}})
    event(id,"response_completed",{response_id="round1"})
    event(id,"completed",{result={text="",tool_calls={{id="probe",name="self_compact",arguments={}}},finish_reason="tool_calls"}})
  elseif count==2 and CASE=="hard" then
    event(id,"completed",{result={text="done",finish_reason="stop"}})
  elseif count==2 then
    event(id,"response_completed",{response_id="round2"})
    if CASE=="partial" then event(id,"error",{message="later native round failed"}); return end
    event(id,"completed",{result={text="",tool_calls={{id="self1",name="self_compact",arguments={}},{id="sibling",name="echo",arguments={}},{id="self2",name="self_compact",arguments={}}},finish_reason="tool_calls"}})
  elseif count==3 and (CASE=="structured" or CASE=="dynamic") then
    event(id,"completed",{result={tool_calls={{id="write",name="write_output",arguments={new_string=CASE=="dynamic" and '["item"]' or '{"answer":"done"}',validate=true}}},finish_reason="tool_calls"}})
  elseif count==4 and (CASE=="structured" or CASE=="dynamic") then
    event(id,"completed",{result={tool_calls={{id="submit",name="submit_output",arguments={}}},finish_reason="tool_calls"}})
  else
    event(id,"response_completed",{response_id="round3"})
    event(id,"completed",{result={text="done",finish_reason="stop"}})
  end
end)
nefor.on(name..".chat.append",function(body)
  witness("frozen_message",body)
  if CASE == "authored-cancel" and body.message.role == "user" then
    latest_frozen_user[body.chat_id] = body.message.content
  end
end)
local compact_count = 0
nefor.on(name..".chat.compact",function(body)
  witness("compact",body)
  compact_count=compact_count+1
  if CASE=="cancel" or (CASE=="authored-cancel" and compact_count==1) then return end
  local checkpoint = "opaque-native-test"
  if CASE == "authored-cancel" and latest_frozen_user[body.chat_id] == fresh_prompt then checkpoint = fresh_checkpoint end
  nefor.emit_raw(name..".chat.compaction.commit",{chat_id=body.chat_id,model="gpt-test",model_context_artifact={items={{type="compaction",encrypted_content=checkpoint}}}})
end)

nefor.on(name..".chat.cancel",function(body)
  witness("cancel",body)
  nefor.emit_raw(name..".chat.compaction.commit",{chat_id=body.chat_id,model="gpt-test",model_context_artifact={items={{type="compaction",encrypted_content="late"}}}})
end)
