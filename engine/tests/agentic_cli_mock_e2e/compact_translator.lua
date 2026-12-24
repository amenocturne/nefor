-- The mock provider lowers requests with the ChatGPT translator, which
-- supports compaction.
return function(phase, value)
  if phase ~= "composition-start" then return value end
  local provider = require("libs.compositors.translated-provider")
  local spawn_spec = provider.spawn_spec
  provider.spawn_spec = function(name, command, options)
    if name == "mock-plugin" then
      options.translator = require("chatgpt-provider").translator
      options.tool_gate = "tool-gate"
    end
    return spawn_spec(name, command, options)
  end
  return value
end
