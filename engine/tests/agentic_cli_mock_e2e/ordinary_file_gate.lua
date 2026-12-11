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
  if phase ~= "composition-start" then return value end
  local tools = require("libs.compositors.tools")
  local gate = tools.gate_spec
  tools.gate_spec = function(name, argv, options)
    strip(argv)
    return gate(name, argv, options)
  end
  local actor = require("core.actor")
  local identity = actor.identity_spec
  actor.identity_spec = function(name, command)
    if name == "mag" then strip(command) end
    return identity(name, command)
  end
  return value
end
