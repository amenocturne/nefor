-- The lead, its requests and the workflows started for them.
local message = require("nefor.message_type").new

return {
  -- The whole selection (provider, model, reasoning_effort) and the whole list
  -- of request_ids, each replaced, not extended, on receipt.
  model_in_use = message("agentic_loop.model_in_use"),
  turn_requests = message("agentic_loop.turn_requests"),
  request_failed = message("agentic_loop.request_failed"), -- request_id, error

  -- Both name run_id and request_ids, and the beginning also the run_name and the
  -- conversation_id of the agent that started it. The end carries the request failure,
  -- if any, and only a deferred lead result carries text for another turn.
  workflow_started = message("workflow.started"),
  workflow_ended = message("workflow.ended"),
  undeliverable = message("workflow.completion_undeliverable"),

  -- Controls: request_ids to interrupt, or to fail with error.
  stop_requests = message("agentic_loop.stop_requests"),
  capability_lost = message("agentic_loop.capability_lost"), -- authority, message, interrupt_workflows
  interrupt_workflows = message("agentic_loop.interrupt_workflows"),
  mag_lost = message("agentic_loop.mag_lost"), -- message

  -- A person's request is over: { request_id, session_id, status, answer, error }.
  request_completed = message("agentic_loop.request_completed"),
}
