-- What happens in the conversation of an agent, besides what its model is asked and answers
-- (provider_protocol.lua).
local message = require("nefor.message_type").new

return {
  -- The conversation of an agent begins, and ends with the workflow `run_id`. That of the lead,
  -- whose `principal` is "lead", goes on when the session is opened again. Meanwhile it is made
  -- of what a provider is asked and answers (lua/libs/conversation-history/init.lua), and of messages
  -- that are `added` without asking.
  opened = message("conversation.opened"),
  added = message("conversation.added"),
  -- The user went back in it: only the first `keep` of its `length` messages stay.
  rewound = message("conversation.rewound"),
  -- An agent works from the beginning of a `turn` to its end. `how` is "Final", "Failed" with an
  -- `error`, or "Cancelled". Then `running_workflows` are how many it still hears of.
  turn_started = message("conversation.turn_started"),
  turn_ended = message("conversation.turn_ended"),
  -- The user stopped this `turn` of an agent. Nothing begins for it any more (nodes/nudges.lua
  -- of the example agent).
  turn_stopped = message("conversation.turn_stopped"),
  compaction_prepare_request = message("conversation.compaction.prepare.request"),
  compaction_prepared = message("conversation.compaction.prepared"),
}
