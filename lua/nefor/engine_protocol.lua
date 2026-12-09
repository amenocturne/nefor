-- Engine lifecycle facts consumed by Lua composition.
local message = require("nefor.message_type").new

return {
  interrupt_requested = message("engine.interrupt_requested"),
  plugin_process_terminated = message("engine.plugin_process_terminated"),
}
