-- Conversation-level provider operations. The MAG bridge requests and the
-- compositor operations are distinct wire messages.
local message = require("nefor.message_type").new

return {
  invoke_requested = message("conversation.provider.invoke.request"),
  cancel_requested = message("conversation.provider.cancel.request"),
  generate = message("conversation.provider.invoke"),
  cancel = message("conversation.provider.cancel"),
  -- The existing single kind carries deltas and terminal events alike.
  event_reported = message("conversation.provider.event.reported"),
  event = message("conversation.provider.event"),
  invoke_rejected = message("conversation.provider.invoke.rejected"),
  cancel_rejected = message("conversation.provider.cancel.rejected"),
  event_rejected = message("conversation.provider.event.rejected"),
  context_included = message("conversation.provider.context_included"),
  context_usage = message("conversation.provider.context_usage"),
}
