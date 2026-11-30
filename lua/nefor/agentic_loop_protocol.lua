-- Facts shared by the agentic loop and its frontends.
local message = require("nefor.message_type").new

return {
  ready = message("agentic_loop.ready"),
  request_completed = message("agentic_loop.request_completed"),
}
