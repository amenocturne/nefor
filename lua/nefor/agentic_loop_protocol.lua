-- What the agentic loop tells everyone.
local message = require("nefor.message_type").new

return {
  -- A person's request is over: { request_id, session_id, status, answer, error }.
  request_completed = message("agentic_loop.request_completed"),
}
