-- Use the reusable manager's legacy lookup path, which answers tool result
-- requests on the bus, and observe it.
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
