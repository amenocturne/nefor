-- Validate both sides of each config firing against the compiled graph.
local spec = ...
local function check(descriptor, value)
  local validation = nefor.semantic_type.validate_value(descriptor, value)
  assert(validation.ok, nefor.json.encode(validation))
end
local emitted = {}
local unused
local reply, index = nil, 0
local receive = require("runtime.mag-nudges").new(function(done)
  if done.kind == "mag.diagnostic" then unused = done.diagnostic; return end
  assert(not reply and done.kind == "graph.node.done")
  reply = done
end)
local function fire(kind, node, params, event)
  index = index + 1
  local firing = "fire:" .. index
  reply = nil
  receive {kind=kind, run_id="run", node_id=node, firing_id=firing, params=params, input=event, metadata={{messages=event.constructor == "Projected" and event.value.content or nil}}}
  assert(reply and reply.run_id == "run" and reply.node_id == node and reply.firing_id == firing)
  return reply
end
local function put(kind, payload)
  local event = {constructor=kind, value=payload}
  check(spec.input.type, event)
  local done = fire("graph.node.nudges", spec.id, spec.params, event)
  if done.error then return done.error end
  assert(done.output.wire == spec.outputs[1].wire)
  check(spec.outputs[1].type, done.output.value)
  local outcome, dispatch = table.unpack(done.output.value)
  if kind == "Answer" then
    assert(outcome.constructor == "Answer" and outcome.value == payload)
    emitted[#emitted+1] = outcome.value
  else
    assert(outcome.constructor == "Pending")
  end
  if dispatch.constructor == "Send" then
    emitted[#emitted+1] = dispatch.value
  else
    assert(dispatch.constructor == "Held")
  end
end
local function person(item, text)
  return item.constructor == "Person" and item.value.text == text
end
local workflow = {before="[child] ", text="workflow", after="", output_path={present=false, value=""}}
local answer = {constructor="Ok", value="done"}
local null = nefor.json.decode("null")
local function ref(id)
  return {id=id, name="read_file", origin={constructor="Standalone", value=null}, settlement={constructor="Returned", value=null}}
end
local batch = {executor="tools", firing_id="tools:1", results={ref("one"), ref("two")}}
local messages = {{role="user", content="B"}, {role="user", content="B continued"}}
local projected = {content=messages}
put("Prompt", "A"); put("Projected", projected); put("Nudge", {text="one"}); put("Prompt", "C"); put("Nudge", {text="two"})
assert(#emitted == 1 and emitted[1].constructor == "Start" and emitted[1].value == "A")
put("Results", batch)
local round = emitted[2].value
assert(#emitted == 2 and emitted[2].constructor == "Resume" and round.feedback == batch)
assert(#round.following == 2 and person(round.following[1], "one") and person(round.following[2], "two"))
put("Results", batch)
assert(#emitted == 3 and emitted[3].value.feedback == batch and nefor.json.encode(emitted[3].value.following) == "[]")
put("WorkflowResult", workflow); put("Nudge", {text="late"}); assert(#emitted == 3)
put("Answer", answer)
assert(emitted[4] == answer and emitted[5].constructor == "Followup" and emitted[5].value[1].constructor == "InternalAsyncCompletion" and emitted[5].value[1].value == workflow and person(emitted[5].value[2], "late"))
put("Answer", answer)
assert(emitted[6] == answer and emitted[7].constructor == "Projected" and emitted[7].value.messages == messages)
put("Answer", answer); assert(emitted[8] == answer and emitted[9].value == "C")
put("Answer", answer); assert(emitted[10] == answer and #emitted == 10)
batch.results[2].settlement = {constructor="Interrupted", value="stop"}
assert(put("Results", batch):find("without an open turn", 1, true) and #emitted == 10)
assert(unused.firing_id == batch.firing_id and #unused.slots == 1 and unused.slots[1].id == "one")
put("Nudge", {text="idle"}); assert(emitted[11].constructor == "Followup" and person(emitted[11].value[1], "idle"))
local failed = {constructor="Error", value={last_output=nefor.json.decode("null"), reason={constructor="ProviderError", value={message="failed", detail={present=false, value=""}}}}}
put("Answer", failed); assert(#emitted == 12 and emitted[12] == failed)

local function completion(tag, payload)
  local done = fire("graph.node.completion_nudges", "stream", {hold_until_completion=true},
    {constructor=tag, value=payload})
  assert(done.output.wire == "nefor.nudges.Dispatch")
  return done.output.value
end
assert(completion("Prompt", "stream").value.constructor == "Start")
assert(completion("Nudge", {text="after"}).constructor == "Held")
local resume = completion("Results", batch).value
assert(resume.constructor == "Resume" and resume.value.feedback == batch)
assert(nefor.json.encode(resume.value.following) == "[]")
local followup = completion("Completed", nefor.json.decode("null")).value
assert(followup.constructor == "Followup" and person(followup.value[1], "after"))
assert(completion("Completed", nefor.json.decode("null")).constructor == "Held")

local function worker(tag, payload)
  local event = {constructor=tag, value=payload}
  check(spec.input.type, event)
  local done = fire("graph.node.nudges", "worker", {one_shot=true, publish_cancelled=true}, event)
  check(spec.outputs[1].type, done.output.value)
  return table.unpack(done.output.value)
end
worker("Prompt", "active")
worker("Prompt", "stale")
worker("Nudge", {text="held"})
local _, interrupted = worker("Results", batch)
assert(interrupted.value.constructor == "Resume" and #interrupted.value.value.following == 0)
local cancelled, held = worker("Cancelled", {reason="stop"})
assert(cancelled.constructor == "Cancelled" and cancelled.value.reason == "stop" and held.constructor == "Held")
local _, fresh = worker("Prompt", "fresh")
assert(fresh.value.constructor == "Start" and fresh.value.value == "fresh")
local accepted, idle = worker("Answer", answer)
assert(accepted.constructor == "Answer" and idle.constructor == "Held")

-- A live inbox can release feedback after the model has closed its turn.
local diagnostic
local stock = require("runtime.mag-stock-turn")(function(actor, deps)
  return actor.new(function(body)
    if body.kind == "mag.diagnostic" then
      assert(not diagnostic and body.from == batch.executor)
      diagnostic = body.diagnostic
    end
  end, deps)
end, { projection = require("libs.model-context").new(require("libs.model-context-policy")), catalog = {} })
stock {kind="mag.model_turn", run_id="run", node_id="model", firing_id="feedback",
  context={scope="test"}, input={constructor="Right", value=interrupted.value.value}}
assert(diagnostic.kind == "unused_tool_results" and diagnostic.reason == "feedback_without_waiting_turn")
assert(diagnostic.firing_id == batch.firing_id and #diagnostic.slots == 1 and diagnostic.slots[1].id == "one")
