-- The lead, which is the agent that the user talks to, and the workflows that agents start.
local message = require("nefor.message_type").new

return {
  -- The id of the lead's run in MAG. Those of workflows are made up.
  RUN = "lead",

  -- The model that the lead asks from now on: { provider, model, reasoning_effort }. New
  -- workflows get the same one. It also says which `conversation_id` the lead has, and is said
  -- before anything happens there.
  model_in_use = message("lead.model_in_use"),
  -- Its graph has ended, and why: `message`. Nobody answers the user any more.
  ended = message("lead.ended"),

  -- A workflow, with its run_id and run_name, and the conversation_id of the agent that started
  -- it. An end that is `stopped_by_user` gives that agent nothing to do.
  workflow_started = message("workflow.started"),
  workflow_ended = message("workflow.ended"),

  -- MAG is gone, and every graph with it. `message` says why.
  mag_lost = message("lead.mag_lost"),
}
