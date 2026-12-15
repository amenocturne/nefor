-- Snapshot the model-facing part of the gate's advertisements after
-- validate_toolsets has checked that names are unique across sources.
local json = require("nefor.json_copy")

return function(sources)
  local specs = {}
  for _, source in ipairs(sources) do
    for _, definition in ipairs(source.tools) do
      if not definition.workflow_only then
        local spec = definition.spec()
        spec.owner = source.name
        spec.context = nil -- folder discovery belongs to the gate
        spec.execution = spec.execution or { kind = "routed" }
        specs[spec.name] = spec
      end
    end
  end

  -- A request may tailor its copy without changing later requests.
  return setmetatable({}, {
    __index = function(_, name) return json.copy(specs[name]) end,
    __newindex = function() error("the MAG tool catalog is read-only", 2) end,
    __metatable = false,
  })
end
