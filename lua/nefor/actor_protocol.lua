-- What the Lua executor observes about actors.
local message = require("nefor.message_type").new

return {
  -- A Lua callback raised: a handler, a process or timer callback, or a
  -- deferred task. The executor publishes it with a bounded `message`. It is a
  -- bug in the config or a library, never the outcome of a request.
  handler_failed = message("actor.handler_failed"),
}
