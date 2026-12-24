local published, native = {}, {}
local context = {messages={},watermark=0}
nefor.engine = { now = function()return "t"end, send = function(payload)
  published[#published+1]=nefor.json.decode(payload).body
end }
local supported = true
local translator = {
  kinds={models_list_requested="p.models.list_requested",models_listed="p.models.listed"},
  compaction_capability=function()return {kind=supported and "supported" or "unsupported",reason="unused"}end,
  outbound=function()return nil end,
  inbound=function()return nil end,
}
package.preload["bridge-test-translator"]=function()return {translator=function()return translator end}end
local function new_spec()
  local spec = require("libs.compositors.translated-provider").spawn_spec("p",{"unused"},{
    selected_provider = function() return "p" end,
    conversations={context=function()return context end},translator=require("bridge-test-translator").translator})
  function spec.send(value)
    native[#native + 1] = value.body
    return true
  end
  return spec
end
local spec = new_spec()
supported = false
local plain = new_spec()
local function request(id,policy,target)
  (target or spec).to_plugin({{from="mag",body={kind="conversation.compaction.prepare.request",request_id=id,provider="p",model="m",policy=policy}}})
end
request("disabled",{kind="Disabled"});assert(published[1].outcome.kind=="Ready" and published[1].outcome.capability.kind=="supported" and #native==0)
request("disabled-unsupported",{kind="Disabled"},plain);assert(published[2].outcome.kind=="Ready" and published[2].outcome.capability.kind=="unsupported")
request("unsupported",{kind="Thresholds"},plain);assert(published[3].outcome.error.code=="compaction_unsupported")
request("a",{kind="Thresholds"});request("b",{kind="Thresholds"})
assert(#native==1 and #published==3)
spec.from_plugin({{from="p",body={kind="p.models.listed",models={"m"},context_windows={m=100}}}})
local seen={}
for _,body in ipairs(published)do if body.kind=="conversation.compaction.prepared"then seen[body.request_id]=body.outcome end end
assert(seen.a.kind=="Ready" and seen.b.kind=="Ready" and seen.a.regular_window==100 and seen.b.regular_window==100)
request("known",{kind="Thresholds"});assert(published[#published].outcome.kind=="Ready" and #native==1)
spec.from_plugin({{from="p",body={kind="p.models.listed",models={"m"},context_windows={}}}})
request("missing",{kind="Thresholds"});assert(published[#published].outcome.error.code=="compaction_capacity_missing")
request("disabled-still",{kind="Disabled"});assert(published[#published].outcome.kind=="Ready")
-- Inclusion is attested from the messages the model gets, not from the caller's arbitrary notice ID.
translator.complete=function(native_request,view)
  return {kind="native.complete",request_id=native_request.request_id,messages=view.messages}
end
context={messages={{id="notice-message",role="system",content="usage notice"}},watermark=7,history_id="m1",
  policy_state={notices={n={message_id="notice-message",epoch_id="e"}}}}
local function invoke(id,notice)
  spec.to_plugin({{from="conversation-manager",body={kind="conversation.provider.invoke",approval_policy="Default",provider="p",model="m",request_id=id,
    conversation_id="c",notice_id=notice,epoch_id="e",watermark=7}}})
end
local before=#native
invoke("included","n")
assert(#native==before+1 and native[#native].messages[1].content=="usage notice")
local found=false
for _,b in ipairs(published)do if b.kind=="conversation.provider.context_included" and b.request_id=="included"then found=true end end
assert(found)
context.messages={};before=#native
invoke("omitted","n");assert(#native==before and published[#published].error.code=="notice_not_in_submitted_context")
invoke("fabricated","other");assert(#native==before and published[#published].error.code=="notice_not_in_submitted_context")
