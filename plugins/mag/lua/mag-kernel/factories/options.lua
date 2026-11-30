local kinds = require("kinds")
local approval = require("node-approval")
local selection = {kind="named", name="nefor.turn.GenerationSelection", arguments={}}
local input = {kind="adt", name="nefor.options.Input", arguments={}, constructors={
  {name="Applied", payload=selection},
  {name="Selection", payload=selection},
}}
local IN, CHANGED = "nefor.options.Input", "nefor.options.Changed"
local M = {applied = {wire="nefor.options.Applied", type=selection, required=false}}
M.declaration = {
  name="options", approval=approval.inert("generation selection"),
  semantic={input=input, output=selection, inputs={{wire=IN, type=input}}, outputs={{wire=CHANGED, type=selection}}},
  params={}, inputs={event=IN}, outputs={CHANGED}, signals={}, template={relocations={}},
}

function M.construct(id, _, emit)
  local instance = {id=id}
  function instance.deliver(activation)
    local event = activation.messages[1].message.value
    if event.constructor == "Selection" then emit({kind=CHANGED, from=id, value=event.value}) end
    -- An acknowledgement is not a new selection.
    return {status="ok"}
  end
  emit({kind=kinds.ready, from=id})
  return instance
end

return M
