-- The existing session replay frames and final resume marker are distinct.
-- In particular, replay_end can recur once per chunk; resume_ended cannot.
local message = require("nefor.message_type").new

return {
  replay_start = message("sessions.replay.start"),
  replay_end = message("sessions.replay.end"),
  resume_ended = message("sessions.resume_done"),
  flush_requested = message("sessions.flush_request"),
  flush_done = message("sessions.flush_done"),
  model_selected = message("chat.model.set"),
  model_selection_ack = message("chat.model.set_ack"),
  model_selection_failed = message("chat.model.set_failed"),
  reasoning_selected = message("chat.reasoning.set"),
  reasoning_selection_ack = message("chat.reasoning.set_ack"),
}
