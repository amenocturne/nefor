-- What a provider is asked for a conversation of an agent, and what it says.
local message = require("nefor.message_type").new

return {
  generate = message("conversation.provider.invoke"),
  cancel = message("conversation.provider.cancel"),
  -- What a provider says about a request, from the first piece of the answer to its end.
  -- `event` says which: text_delta, usage, retry, completed, failed and others. A `failed` one
  -- that is `passing` can go well when the same is asked again later.
  event = message("conversation.provider.event"),
  -- Make the older part of an agent's conversation shorter. How it ended comes as an `event`:
  -- `compacted` with a `checkpoint`, or `failed`.
  compact = message("conversation.provider.compact"),
}
