local kinds = require("kinds")
local approval = require("node-approval")
local M = {}
local input = {kind="named", name="nefor.nudges.Input", arguments={}}
local release = {kind="named", name="nefor.nudges.Release", arguments={}}
local answer = {kind="variable", name="A"}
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
  local function send(tag, value)
    emit({kind=OUT, from=id, value={constructor=tag, value=value}})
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
    local event = activation.messages[1].message.value
    local tag, value = event.constructor, event.value
    if tag == "Prompt" then
      if active then prompts[#prompts+1] = value else active = true; send("Start", value) end
    elseif tag == "Nudge" then
      nudges[#nudges+1] = value
      if not active then active = true; send("Followup", take_nudges()) end
    elseif not active then
      return fail("nudges '" .. id .. "' received feedback without an open turn; route the starting input through this node")
    elseif tag == "Results" then
      send("Resume", {feedback=value, following=take_nudges()})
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
