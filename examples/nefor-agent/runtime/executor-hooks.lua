-- Register the example's plugin ingress and process-loss callbacks. Each
-- process's stdout lines go to the actor that spawned it.
local function install_executor_hooks(process_loss)
  _G.invoke_from_plugin_batch = require("core.actor").invoke_from_plugin_batch
  _G.on_process_observation = require("runtime.process-loss")(process_loss)
end

return install_executor_hooks
