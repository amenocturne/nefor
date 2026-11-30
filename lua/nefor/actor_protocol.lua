-- Actor lifecycle messages and runtime observations.
local message = require("nefor.message_type").new

return {
  handler_failed = message("actor.handler_failed"),
  shutdown = message("engine.shutdown"),
}
