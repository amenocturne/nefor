-- Validate both sides of each config firing against the compiled graph.
local spec, violation = ...
local function check(descriptor, value) assert(not violation(descriptor, value), violation(descriptor, value)) end
local emitted = {}
local unused
local reply, index = nil, 0
local receive = require("nodes.nudges").new(function(done)
  if done.kind == "mag.diagnostic" then unused = done.diagnostic; return end
  assert(not reply and done.kind == "graph.node.done")
  reply = done
end)
local function fire(kind, node, params, event)
  index = index + 1
  local firing = "fire:" .. index
  reply = nil
  receive {kind=kind, run_id="run", node_id=node, firing_id=firing, params=params, input=event}
  assert(reply and reply.run_id == "run" and reply.node_id == node and reply.firing_id == firing)
  return reply
end
local types = {}
for _, output in ipairs(spec.outputs) do types[output.wire] = output.type end
-- What an answer gives, each as { what = the name of its wire, value }.
local function given(done)
  local list = {}
  for i, output in ipairs(done.outputs) do
    check(assert(types[output.wire], output.wire), output.value)
    list[i] = {what=output.wire:match("^nefor%.nudges%.(%w+)$"), value=output.value}
  end
  return list
end
local function put(kind, payload)
  local event = {constructor=kind, value=payload}
  check(spec.input.type, event)
  local done = fire("graph.node.nudges", spec.id, spec.params, event)
  if done.error then return done.error end
  for i, item in ipairs(given(done)) do
    assert((item.what == "Answer") == (kind == "Answer" and i == 1))
    emitted[#emitted+1] = item
  end
end
local function person(item, text)
  return item.constructor == "Person" and item.value.text == text
end
local workflow = {before="[child] ", text="workflow", after="", output_path={present=false, value=""}}
local answer = {constructor="Ok", value="done"}
local null = nefor.json.decode("null")
local function ref(id)
  return {id=id, name="read_file", origin={constructor="Standalone", value=null}, settlement={constructor="Returned", value=id}}
end
local batch = {executor="tools", firing_id="tools:1", results={ref("one"), ref("two")}}
put("Prompt", "A"); put("Prompt", "B"); put("Nudge", {text="one"}); put("Prompt", "C"); put("Nudge", {text="two"})
assert(#emitted == 1 and emitted[1].what == "Prompt" and emitted[1].value == "A")
put("Results", batch)
local round = emitted[2].value
assert(#emitted == 2 and emitted[2].what == "Resume" and round.feedback == batch)
assert(#round.following == 2 and person(round.following[1], "one") and person(round.following[2], "two"))
put("Results", batch)
assert(#emitted == 3 and emitted[3].value.feedback == batch and nefor.json.encode(emitted[3].value.following) == "[]")
put("WorkflowResult", workflow); put("Nudge", {text="late"}); assert(#emitted == 3)
put("Answer", answer)
assert(emitted[4].value == answer and emitted[5].what == "Followup" and emitted[5].value[1].constructor == "InternalAsyncCompletion" and emitted[5].value[1].value == workflow and person(emitted[5].value[2], "late"))
put("Answer", answer)
assert(emitted[6].value == answer and emitted[7].what == "Prompt" and emitted[7].value == "B")
put("Answer", answer); assert(emitted[8].value == answer and emitted[9].value == "C")
put("Answer", answer); assert(emitted[10].value == answer and #emitted == 10)
batch.results[2].settlement = {constructor="Interrupted", value="stop"}
assert(put("Results", batch):find("without an open turn", 1, true) and #emitted == 10)
assert(unused.firing_id == batch.firing_id and #unused.slots == 1 and unused.slots[1].id == "one")
put("Nudge", {text="idle"}); assert(emitted[11].what == "Followup" and person(emitted[11].value[1], "idle"))
local failed = {constructor="Error", value={last_output=nefor.json.decode("null"), reason={constructor="ProviderError", value={message="failed", detail={present=false, value=""}}}}}
put("Answer", failed); assert(#emitted == 12 and emitted[12].value == failed)

local function completion(tag, payload)
  local done = fire("graph.node.completion_nudges", "stream", {hold_until_completion=true},
    {constructor=tag, value=payload})
  assert(#done.outputs <= 1)
  return given(done)[1]
end
assert(completion("Prompt", "stream").what == "Prompt")
assert(not completion("Nudge", {text="after"}))
local resume = completion("Results", batch)
assert(resume.what == "Resume" and resume.value.feedback == batch)
assert(nefor.json.encode(resume.value.following) == "[]")
local followup = completion("Completed", nefor.json.decode("null"))
assert(followup.what == "Followup" and person(followup.value[1], "after"))
assert(not completion("Completed", nefor.json.decode("null")))

-- The one that `spec` is of doesn't tell of a cancellation, and this one does.
types["nefor.nudges.Cancelled"] = {kind="named", name="nefor.turn.Cancelled", arguments=nefor.json.mark_array({}),
  body={kind="record", fields={{name="reason", type={kind="primitive", name="String"}}}}}
local function worker(tag, payload)
  local event = {constructor=tag, value=payload}
  check(spec.input.type, event)
  return table.unpack(given(fire("graph.node.nudges", "worker", {one_shot=true, publish_cancelled=true}, event)))
end
worker("Prompt", "active")
worker("Prompt", "stale")
worker("Nudge", {text="held"})
local interrupted = worker("Results", batch)
assert(interrupted.what == "Resume" and #interrupted.value.following == 0)
local cancelled, more = worker("Cancelled", {reason="stop"})
assert(cancelled.what == "Cancelled" and cancelled.value.reason == "stop" and not more)
local fresh = worker("Prompt", "fresh")
assert(fresh.what == "Prompt" and fresh.value == "fresh")
local accepted, idle = worker("Answer", answer)
assert(accepted.what == "Answer" and not idle)

-- A live inbox can release feedback after the model has closed its turn.
local diagnostic
local stock = require("nodes.model_turn").new(function(body)
  if body.kind == "mag.diagnostic" then
    assert(not diagnostic and body.from == batch.executor)
    diagnostic = body.diagnostic
  end
end, {})
stock {kind="mag.model_turn", run_id="run", node_id="model", firing_id="feedback",
  context={scope="test"}, params={}, input={constructor="Right", value=interrupted.value}}
assert(diagnostic.kind == "unused_tool_results" and diagnostic.reason == "feedback_without_waiting_turn")
assert(diagnostic.firing_id == batch.firing_id and #diagnostic.slots == 1 and diagnostic.slots[1].id == "one")
