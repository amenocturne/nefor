local kinds = require("kinds")
local approval = require("node-approval")
local M = {}
local answer = {kind="variable", name="A"}
local prompt = {kind="primitive", name="String"}
local nudge = {kind="named", name="nefor.turn.PersonNudge", arguments={}}
local workflow_result = {kind="named", name="nefor.turn.WorkflowResult", arguments={}}
local turn_nudge = {kind="named", name="nefor.turn.TurnNudge", arguments={}}
local input = {kind="adt", name="nefor.nudges.Input", arguments={}, constructors={
  {name="Answer", payload=answer},
  {name="Nudge", payload=nudge},
  {name="Prompt", payload=prompt},
  {name="Results", payload=require("factories.tool-result").declaration.semantic.input},
  {name="WorkflowResult", payload=workflow_result},
}}
local release = {kind="adt", name="nefor.nudges.Release", arguments={}, constructors={
  {name="Followup", payload={kind="list", item=turn_nudge}},
  {name="Resume", payload={kind="named", name="nefor.turn.Round", arguments={}}},
  {name="Start", payload=prompt},
}}
local OUT, ANSWER = "nefor.nudges.Release", "nefor.agent.Result"
M.declaration = {
  name = "nudges", approval = approval.inert("turn inbox"), type_variables = {"A"},
  semantic = { input = input, output = release,
    inputs = {{wire="nefor.nudges.Input", type=input}},
    outputs = {{wire=OUT, type=release}, {wire=ANSWER, type=answer}} },
  params = {}, inputs = {event="nefor.nudges.Input"}, outputs = {OUT, ANSWER}, signals = {},
}

function M.construct(id, _, emit)
  local active, prompts, nudges = false, {}, {}
  local function send(tag, value, observation, discard)
    emit({kind=OUT, from=id, value={constructor=tag, value=value}}, observation, discard)
  end
  local function take_nudges()
    local held = nudges
    nudges = {}
    nefor.json.mark_array(held)
    return held
  end
  local function fail(reason)
    return {status="failed", failure=kinds.Failed, value={error=reason}}
  end
  local instance = {id=id}
  function instance.deliver(activation)
    local incoming = activation.messages[1]
    local event = incoming.message.value
    local tag, value = event.constructor, event.value
    if tag == "Prompt" then
      if active then prompts[#prompts+1] = value else active = true; send("Start", value) end
    elseif tag == "Nudge" or tag == "WorkflowResult" then
      local origin = tag == "Nudge" and "Person" or "InternalAsyncCompletion"
      nudges[#nudges+1] = {text=value.text, origin={constructor=origin, value=nefor.json.decode("null")}}
      if not active then active = true; send("Followup", take_nudges()) end
    elseif not active then
      local discard = incoming.arrival and incoming.arrival.discard_tool_batch
      if discard then discard("feedback_without_open_inbox_turn") end
      return fail("nudges '" .. id .. "' received feedback without an open turn; route the starting input through this node")
    elseif tag == "Results" then
      local following = take_nudges()
      local arrival = incoming.arrival
      local observation = arrival and arrival.observation
      if observation then
        observation = {kind=observation.kind, value={constructor="Resume", value={feedback=observation.value.value, following=following}}}
      end
      send("Resume", {feedback=value, following=following}, observation, arrival and arrival.discard_tool_batch)
    elseif tag == "Answer" then
      emit({kind=ANSWER, from=id, value=value})
      if #nudges > 0 then send("Followup", take_nudges())
      elseif #prompts > 0 then send("Start", table.remove(prompts, 1))
      else active = false end
    else
      return fail("unknown nudges input: " .. tostring(tag))
    end
    return {status="ok"}
  end
  emit({kind=kinds.ready, from=id})
  return instance
end
return M
