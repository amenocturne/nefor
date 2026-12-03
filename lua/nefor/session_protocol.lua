-- The existing session replay frames and final resume marker are distinct.
-- In particular, replay_end closes only a chunk of the matching opening. Only resume_ended
-- with the actor's current resume_id finishes reconstruction. session_start
-- carries that same id. Its from_import flag binds a successfully seeded
-- historical prefix to this opening, rather than to an ordinary framed resume.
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
  new_requested = message("sessions.new_request"),
  resume_requested = message("sessions.resume_request"),
  session_start = message("sessions.session_start"),
  session_end = message("sessions.session_end"),
  transition_failed = message("sessions.transition_failed"),
  persistence_failed = message("sessions.persistence_failed"),
  resume_loading = message("sessions.resume_loading"),
  replay_progress = message("sessions.replay.progress"),
}
