-- The mock provider plays one that can shorten a conversation.
return function(phase, value)
  if phase ~= "composition-start" then return value end
  local provider = require("libs.compositors.translated-provider")
  local spawn_spec = provider.spawn_spec
  provider.spawn_spec = function(name, command, options)
    if name == "mock-plugin" then
      options.translator = require("libs.mock-provider.compacting").translator
    end
    return spawn_spec(name, command, options)
  end
  return value
end
