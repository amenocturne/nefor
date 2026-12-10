-- Exercise the manager’s public-bus result lookup rather than the stock private reply path.
return function(phase, value)
  if phase == "composition-start" then
    local runtime = require("libs.conversation-manager.runtime")
    local build = runtime.build
    runtime.build = function(options)
      options.private_tool_result_lookup_only = false
      return build(options)
    end
  elseif phase == "session-opening" then
    assert(loadfile(NEFOR_CONFIG_DIR .. "/inspection_artifact_observer.lua"))()
  end
  return value
end
