-- Shared conversation messages and values, with their current wire spellings.
local message = require("nefor.message_type").new

return {
  input_cause = { internal_async_completion = "internal_async_completion" },
  -- The conversation of an agent begins, and ends with the workflow `run_id`. That of the lead,
  -- whose `principal` is "lead", goes on when the session is opened again. Meanwhile it is made
  -- of what a provider is asked and answers (lua/libs/conversation-history.lua), and of messages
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
  active_set = message("conversation.active.set"),
  compaction_prepare_request = message("conversation.compaction.prepare.request"),
  compaction_prepared = message("conversation.compaction.prepared"),
  context_compact_accepted = message("conversation.context.compact.accepted"),
  context_compact_cancel = message("conversation.context.compact.cancel"),
  context_compact_cancelled = message("conversation.context.compact.cancelled"),
  context_compact_complete = message("conversation.context.compact.complete"),
  context_compact_failed = message("conversation.context.compact.failed"),
  context_compact_rejected = message("conversation.context.compact.rejected"),
  context_compact_request = message("conversation.context.compact.request"),
  context_notice_accepted = message("conversation.context.notice.accepted"),
  context_notice_acknowledge = message("conversation.context.notice.acknowledge"),
  context_notice_append = message("conversation.context.notice.append"),
  context_notice_bind = message("conversation.context.notice.bind"),
  context_notice_rejected = message("conversation.context.notice.rejected"),
  context_request = message("conversation.context.request"),
  context_snapshot = message("conversation.context.snapshot"),
  fact_append = message("conversation.fact.append"),
  fact_recorded = message("conversation.fact.recorded"),
  tool_settlement_pending = message("conversation.tool_settlement.pending"),
  fact_rejected = message("conversation.fact.rejected"),
  query_rejected = message("conversation.query.rejected"),
  rewind_rejected = message("conversation.rewind.rejected"),
  rewind_request = message("conversation.rewind.request"),
}
