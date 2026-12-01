local kinds = require("kinds")
local approval = require("node-approval")
local M = {}
local answer = {kind="variable", name="A"}
local prompt = {kind="primitive", name="String"}
local projected = {kind="named", name="nefor.contracts.ProviderInput", arguments={}}
local nudge = {kind="named", name="nefor.turn.PersonNudge", arguments={}}
local workflow_result = {kind="named", name="nefor.turn.WorkflowResult", arguments={}}
local turn_nudge = {kind="named", name="nefor.turn.TurnNudge", arguments={}}
local input = {kind="adt", name="nefor.nudges.Input", arguments={answer}, constructors={
  {name="Answer", payload=answer},
  {name="Cancelled", payload=require("factories.provider-boundary").turn_cancelled.type},
  {name="Nudge", payload=nudge},
  {name="Projected", payload=projected},
  {name="Prompt", payload=prompt},
  {name="Results", payload=require("factories.tool-result").declaration.semantic.input},
  {name="WorkflowResult", payload=workflow_result},
}}
local release = {kind="adt", name="nefor.nudges.Release", arguments={}, constructors={
  {name="Followup", payload={kind="list", item=turn_nudge}},
  {name="Projected", payload=projected},
  {name="Resume", payload={kind="named", name="nefor.turn.Round", arguments={}}},
  {name="Start", payload=prompt},
}}
local OUT, ANSWER = "nefor.nudges.Release", "nefor.agent.Result"
M.declaration = {
  name = "nudges", approval = approval.inert("turn inbox"), type_variables = {"A"},
  semantic = { input = input, output = release,
    inputs = {{wire="nefor.nudges.Input", type=input}},
    outputs = {{wire=OUT, type=release}, {wire=ANSWER, type=answer}} },
  params = {one_shot="boolean"}, template = {relocations={}, parameter_equals={one_shot=true}}, inputs = {event="nefor.nudges.Input"}, outputs = {OUT, ANSWER}, signals = {},
}

local function construct(id, emit, until_completion, one_shot)
  local active, prompts, nudges = false, {}, {}
  local function send(tag, value, observation, discard, metadata)
    emit({kind=OUT, from=id, value={constructor=tag, value=value}, control_metadata=metadata}, observation, discard)
  end
  local function start(prompt)
    active = true
    emit({kind=OUT, from=id, value=prompt.value, messages=prompt.messages})
  end
  local function next_prompt()
    if #prompts > 0 then start(table.remove(prompts, 1)) else active = false end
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
    local message, arrival = incoming.message, incoming.arrival
    local dynamic = message.dynamic
    if dynamic then
      -- Pack preserves DynamicList item and marker frames out of band.
      emit({kind=ANSWER, from=id, value=message.value, semantic_value=message.semantic_value, dynamic=dynamic,
        collection_seq=arrival.collection_seq}, arrival.observation)
      if dynamic.kind == "complete" then
        nudges = {}
        next_prompt()
      end
      return {status="ok"}
    end
    local event = message.value
    local tag, value = event.constructor, event.value
    if tag == "Cancelled" then
      -- Clearing a turn is not permission to release work it held.
      active, prompts, nudges = false, {}, {}
    elseif tag == "Prompt" or tag == "Projected" then
      -- Native prompt messages carry per-message type evidence outside ProviderInput.
      local prompt = {
        value={constructor=tag == "Prompt" and "Start" or "Projected", value=value},
        messages=incoming.message.messages,
      }
      if active then prompts[#prompts+1] = prompt else start(prompt) end
    elseif tag == "Nudge" or tag == "WorkflowResult" then
      if one_shot and not active then return {status="ok"} end
      local origin = tag == "Nudge" and "Person" or "InternalAsyncCompletion"
      nudges[#nudges+1] = {text=value.text, origin={constructor=origin, value=nefor.json.decode("null")}}
      if not active then active = true; send("Followup", take_nudges()) end
    elseif not active then
      local discard = incoming.arrival and incoming.arrival.discard_tool_batch
      if discard then discard("feedback_without_open_inbox_turn") end
      return fail("nudges '" .. id .. "' received feedback without an open turn; route the starting input through this node")
    elseif tag == "Results" then
      local metadata = arrival and arrival.control_metadata
      local hold = until_completion or (metadata and metadata.interruption)
      local following = hold and nefor.json.mark_array({}) or take_nudges()
      local observation = arrival and arrival.observation
      if observation then
        observation = {kind=observation.kind, value={constructor="Resume", value={feedback=observation.value.value, following=following}}}
      end
      send("Resume", {feedback=value, following=following}, observation, arrival and arrival.discard_tool_batch, metadata)
    elseif tag == "Answer" or tag == "Completed" then
      if one_shot and tag == "Answer" and value.constructor == "Ok" and #nudges > 0 then
        -- A late nudge revises this candidate, not a second published answer.
        send("Followup", take_nudges())
        return {status="ok"}
      end
      if tag == "Answer" then
        emit({kind=ANSWER, from=id, value=value}, arrival and arrival.observation)
      end
      if one_shot then nudges = {} end
      if #nudges > 0 then send("Followup", take_nudges())
      else next_prompt() end
    else
      return fail("unknown nudges input: " .. tostring(tag))
    end
    return {status="ok"}
  end
  emit({kind=kinds.ready, from=id})
  return instance
end
function M.construct(id, params, emit) return construct(id, emit, false, params.one_shot) end

local completion_input = {kind="adt", name="nefor.nudges.CompletionInput", arguments={}, constructors={
  {name="Completed", payload={kind="primitive", name="Unit"}},
}}
for _, alternative in ipairs(input.constructors) do
  if alternative.name ~= "Answer" then
    table.insert(completion_input.constructors, alternative)
  end
end
table.sort(completion_input.constructors, function(a, b) return a.name < b.name end)
M.until_completion = {
  declaration = {
    name = "completion-nudges", approval = M.declaration.approval,
    semantic = {input=completion_input, output=release,
      inputs={{wire="nefor.nudges.CompletionInput", type=completion_input}},
      outputs={{wire=OUT, type=release}}},
    params = {hold_until_completion="bool"}, inputs = {event="nefor.nudges.CompletionInput"}, outputs = {OUT}, signals = {},
  },
  construct = function(id, params, emit) return construct(id, emit, params.hold_until_completion) end,
}
return M
