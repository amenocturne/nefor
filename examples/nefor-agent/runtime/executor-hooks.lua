-- Register the example's bus delivery, plugin ingress and process-loss callbacks.
local function install_executor_hooks(ncp, delivery, process_loss)
  _G.dispatch = require("runtime.delivery-route").new(delivery)
  _G.invoke_from_plugin = function(source, payload) ncp.invoke_from_plugin(source, payload) end
  _G.on_process_observation = require("runtime.process-loss")(process_loss)
end

return install_executor_hooks
