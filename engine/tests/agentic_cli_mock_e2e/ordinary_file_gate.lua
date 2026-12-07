-- Route file tools through the ordinary gate: no ordered file approval, and
-- neither the gate nor MAG names a file tool source.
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
  local basic, gate = tools.basic_actor_spec, tools.gate_spec
  tools.basic_actor_spec = function(options)
    options.ordered_file_approval = nil
    return basic(options)
  end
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
