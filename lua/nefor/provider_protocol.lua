-- Conversation-level provider operations. The MAG bridge requests and the
-- compositor operations are distinct wire messages.
local message = require("nefor.message_type").new

return {
  invoke_requested = message("conversation.provider.invoke.request"),
  cancel_requested = message("conversation.provider.cancel.request"),
  generate = message("conversation.provider.invoke"),
  cancel = message("conversation.provider.cancel"),
  -- What a provider says about a request, from the first piece of the answer to its end.
  -- `event` says which: text_delta, usage, retry, completed, failed and others. A `failed` one
  -- that is `passing` can go well when the same is asked again later.
  event = message("conversation.provider.event"),
  -- Make the older part of an agent's conversation shorter. How it ended comes as an `event`:
  -- `compacted` with a `checkpoint`, or `failed`.
  compact = message("conversation.provider.compact"),
  invoke_rejected = message("conversation.provider.invoke.rejected"),
  context_included = message("conversation.provider.context_included"),
}
