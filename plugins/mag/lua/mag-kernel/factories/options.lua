local kinds = require("kinds")
local approval = require("node-approval")
local selection = {kind="named", name="nefor.turn.GenerationSelection", arguments={}}
local IN, CHANGED = "nefor.options.Input", "nefor.options.Changed"
local M = {}
M.declaration = {
  name="options", approval=approval.inert("generation selection"),
  semantic={input=selection, output=selection, inputs={{wire=IN, type=selection}}, outputs={{wire=CHANGED, type=selection}}},
  params={}, inputs={selection=IN}, outputs={CHANGED}, signals={}, template={relocations={}},
}

function M.construct(id, _, emit)
  local instance = {id=id}
  function instance.deliver(activation)
    emit({kind=CHANGED, from=id, value=activation.messages[1].message.value})
    return {status="ok"}
  end
  emit({kind=kinds.ready, from=id})
  return instance
end

return M
