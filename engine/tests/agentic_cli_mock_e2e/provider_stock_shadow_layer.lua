-- Providers read the shared conversation reader instead of their own
-- history, and provider-stock-shadow.lua lowers each request a second time
-- from a local history to compare.
return function(phase, value)
  if phase ~= "composition-start" then return value end
  local service_module = require("libs.conversation-manager.service")
  local new_service = service_module.new
  local service
  service_module.new = function(...)
    service = new_service(...)
    return service
  end
  local is_resume = false
  for _, arg in ipairs(nefor.runtime.argv) do if arg == "--resume" then is_resume = true end end
  local provider = require("libs.compositors.provider")
  local stock = { spawn_spec = provider.spawn_spec }
  local reader
  provider.spawn_spec = function(name, command, options)
    local opening = options.import_opening
    options.own_history, options.import_opening = nil, nil
    reader = reader or service:reader()
    options.conversations = reader
    local shadow = dofile(NEFOR_CONFIG_DIR .. "/provider-stock-shadow.lua")(stock, NEFOR_CONFIG_DIR, opening, is_resume)
    return shadow.spawn_spec(name, command, options)
  end
  return value
end
