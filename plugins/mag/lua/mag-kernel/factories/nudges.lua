local kinds = require("kinds")
local approval = require("node-approval")
local M = {}
local answer = {kind="variable", name="A"}
local prompt = {kind="primitive", name="String"}
local projected = {kind="named", name="nefor.contracts.ProviderInput", arguments={}}
local nudge = {kind="named", name="nefor.turn.PersonNudge", arguments={}}
local workflow_result = {kind="named", name="nefor.turn.WorkflowResult", arguments={}}
local turn_nudge = {kind="named", name="nefor.turn.TurnNudge", arguments={}}
local cancelled = require("factories.provider-boundary").turn_cancelled
local input = {kind="adt", name="nefor.nudges.Input", arguments={answer}, constructors={
  {name="Answer", payload=answer},
  {name="Cancelled", payload=cancelled.type},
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
    outputs = {{wire=OUT, type=release}, {wire=ANSWER, type=answer}, cancelled} },
  params = {one_shot="boolean", publish_cancelled="bool?"}, template = {relocations={}, parameter_equals={one_shot=true}}, inputs = {event="nefor.nudges.Input"}, outputs = {OUT, ANSWER, cancelled.wire}, signals = {},
}

local function construct(id, emit, until_completion, one_shot, publish_cancelled)
  local phase, prompts, nudges = "idle", {}, {}
  local function send(tag, value, observation, discard, metadata)
    emit({kind=OUT, from=id, value={constructor=tag, value=value}, control_metadata=metadata}, observation, discard)
  end
  local task_occurrence, collection_candidate
  local function start(queued_prompt)
    phase = "active"
    task_occurrence = one_shot and nefor.opaque_id() or nil
    emit({kind=OUT, from=id, value=queued_prompt.value, messages=queued_prompt.messages,
      control_metadata=task_occurrence and {task_occurrence=task_occurrence}})
  end
  local function next_prompt()
    task_occurrence = nil
    if #prompts > 0 then start(table.remove(prompts, 1)) else phase = "idle" end
  end
  local function take_nudges()
    local held = nudges
    nudges = {}
    nefor.json.mark_array(held)
    return held
  end
  local function revise_candidate()
    if not one_shot or #nudges == 0 then return false end
    -- Keep the task occurrence across model legs; only publishing retires it.
    send("Followup", take_nudges(), nil, nil, {task_occurrence=task_occurrence})
    return true
  end
  local function commit_candidate(publish, revisable)
    if phase ~= "active" then return end
    if revisable and revise_candidate() then return end
    -- Routing is synchronous. Close admission before emitting any part of the
    -- result, but don't start queued work until all its routes have returned.
    phase, task_occurrence = "publishing", nil
    nudges, collection_candidate = {}, nil
    publish()
    next_prompt()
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
      local frame = {kind=ANSWER, from=id, value=message.value, semantic_value=message.semantic_value,
        dynamic=dynamic, collection_seq=arrival.collection_seq}
      if one_shot then
        if phase ~= "active" then return {status="ok"} end
        -- A submitted collection is one candidate. Do not publish even its
        -- first item (or empty marker) until the inbox can commit the whole.
        collection_candidate = collection_candidate or {}
        collection_candidate[#collection_candidate+1] = {frame=frame, observation=arrival.observation}
        if dynamic.kind == "complete" then
          local candidate = collection_candidate
          collection_candidate = nil
          commit_candidate(function()
            for _, item in ipairs(candidate) do emit(item.frame, item.observation) end
          end, true)
        end
      else
        emit(frame, arrival.observation)
        if dynamic.kind == "complete" then
          nudges = {}
          next_prompt()
        end
      end
      return {status="ok"}
    end
    local event = message.value
    local tag, value = event.constructor, event.value
    if phase == "publishing" and tag ~= "Prompt" and tag ~= "Projected" then
      if arrival.reject_deferred then arrival.reject_deferred() end
      local discard = arrival and arrival.discard_tool_batch
      if discard then discard("feedback_after_worker_commit") end
      return {status="ok"}
    end
    if tag == "WorkflowResult" and one_shot
        and (phase ~= "active" or not arrival.control_metadata
          or arrival.control_metadata.task_occurrence ~= task_occurrence) then
      if arrival.reject_deferred then arrival.reject_deferred() end
      return {status="ok"}
    end
    if tag == "Cancelled" then
      -- Clearing a turn is not permission to release work it held.
      phase, prompts, nudges = "idle", {}, {}
      task_occurrence, collection_candidate = nil, nil
      if publish_cancelled then emit({kind=cancelled.wire, from=id, value=value}) end
    elseif tag == "Prompt" or tag == "Projected" then
      -- Native prompt messages carry per-message type evidence outside ProviderInput.
      local incoming_prompt = {
        value={constructor=tag == "Prompt" and "Start" or "Projected", value=value},
        messages=incoming.message.messages,
      }
      if phase ~= "idle" then prompts[#prompts+1] = incoming_prompt else start(incoming_prompt) end
    elseif tag == "Nudge" or tag == "WorkflowResult" then
      if one_shot and phase ~= "active" then
        return {status="ok"}
      end
      local origin = tag == "Nudge" and "Person" or "InternalAsyncCompletion"
      nudges[#nudges+1] = {constructor=origin, value=value}
      if phase == "idle" then phase = "active"; send("Followup", take_nudges()) end
    elseif phase ~= "active" then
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
      local function publish_answer()
        if tag == "Answer" then
          emit({kind=ANSWER, from=id, value=value}, arrival and arrival.observation)
        end
      end
      if one_shot then
        commit_candidate(publish_answer, tag == "Answer" and value.constructor == "Ok")
        return {status="ok"}
      end
      publish_answer()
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
function M.construct(id, params, emit) return construct(id, emit, false, params.one_shot, params.publish_cancelled) end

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
