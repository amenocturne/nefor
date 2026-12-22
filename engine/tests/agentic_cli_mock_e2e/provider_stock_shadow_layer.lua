-- Providers read the shared conversation reader instead of their own
-- history, and provider-stock-shadow.lua lowers each request a second time
-- from a local history to compare.
return function(phase, value)
  if phase ~= "composition-start" then return value end
  local service_module = require("libs.conversation-manager.service")
  -- The conversation reader creates its store after the providers are built,
  -- so make it here and hand the reader the same one.
  local service = service_module.new()
  service_module.new = function() return service end
  local is_resume = false
  for _, arg in ipairs(nefor.runtime.argv) do if arg == "--resume" then is_resume = true end end
  local provider = require("libs.compositors.provider")
  local stock = { spawn_spec = provider.spawn_spec }
  local reader
  local history = require("libs.provider-history")
  local new_history, opening = history.new, nil
  history.new = function(options)
    opening = options.import_opening
    return new_history(options)
  end
  provider.spawn_spec = function(name, command, options)
    reader = reader or service:reader()
    options.conversations = reader
    local shadow = dofile(NEFOR_CONFIG_DIR .. "/provider-stock-shadow.lua")(stock, NEFOR_CONFIG_DIR, opening, is_resume)
    return shadow.spawn_spec(name, command, options)
  end
  return value
end
