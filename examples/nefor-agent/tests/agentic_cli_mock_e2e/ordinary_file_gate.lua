-- Exercise MAG without a designated file source: file tools go through the ordinary gate.
local function strip(argv)
  for i = #argv - 1, 1, -1 do
    if argv[i] == "--file-tool-source" then
      table.remove(argv, i + 1)
      table.remove(argv, i)
    end
  end
end
return function(phase, value)
  if phase == "composition-start" then
    local tools = require("libs.compositors.tools")
    local gate = tools.gate_spec
    tools.gate_spec = function(name, argv, options)
      strip(argv)
      return gate(name, argv, options)
    end
  elseif phase == "actor-start" then
    local mag
    for _, spec in ipairs(value) do
      if spec.name == "mag" then mag = spec end
    end
    strip(assert(mag, "ordinary file gate fixture: no MAG actor").command)
    for _, arg in ipairs(mag.command) do assert(arg ~= "--file-tool-source") end
  end
  return value
end
