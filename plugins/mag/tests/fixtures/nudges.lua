-- Drive one factory instance in a fixed order; the fixture's actual MAG
-- descriptors check every value at ingress and egress. No provider or clock.
local spec = ...
local function check(descriptor, value)
  local validation = nefor.semantic_type.validate_value(descriptor, value)
  assert(validation.ok, nefor.json.encode(validation))
end
local emitted, transport = {}, {}
local gate = require("factories.nudges").construct("inbox", {}, function(message)
  if message.kind == require("kinds").ready then return end
  local port = message.kind == "nefor.agent.Result" and spec.outputs[2] or spec.outputs[1]
  assert(message.kind == port.wire)
  check(port.type, message.value)
  emitted[#emitted+1] = message.value
  transport[#emitted] = message.messages
end)
local function put(kind, payload, messages)
  local event = {constructor=kind, value=payload}
  check(spec.input.type, event)
  return gate.deliver({messages={{message={value=event, messages=messages}}}})
end
local function person(item, text)
  return item.constructor == "Person" and item.value.text == text
end
local workflow = {before="[child] ", text="workflow", after="", output_path={present=false, value=""}}
local answer = {constructor="Ok", value="done"}
local batch = {results={{call_id="one", output="first"}, {call_id="two", output="second"}}}
local projected = {content="B"}
local messages = {{role="user", content="B"}, {role="user", content="B continued"}}
put("Prompt", "A"); put("Projected", projected, messages); put("Nudge", {text="one"}); put("Prompt", "C"); put("Nudge", {text="two"})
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
assert(emitted[6] == answer and emitted[7].constructor == "Projected" and emitted[7].value == projected and transport[7] == messages)
put("Answer", answer); assert(emitted[8] == answer and emitted[9].value == "C")
put("Answer", answer); assert(emitted[10] == answer and #emitted == 10)
assert(put("Results", batch).status == "failed" and #emitted == 10)
put("Nudge", {text="idle"}); assert(emitted[11].constructor == "Followup" and person(emitted[11].value[1], "idle"))
local failed = {constructor="Error", value={last_output=nefor.json.decode("null"), reason={constructor="ProviderError", value={message="failed", detail={present=false, value=""}}}}}
put("Answer", failed); assert(#emitted == 12 and emitted[12] == failed)
