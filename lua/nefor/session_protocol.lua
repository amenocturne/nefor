local message = require("nefor.message_type").new

return {
  flush_requested = message("sessions.flush_request"),
  flush_done = message("sessions.flush_done"),
  model_selected = message("chat.model.set"),
  model_selection_ack = message("chat.model.set_ack"),
  model_selection_failed = message("chat.model.set_failed"),
  reasoning_selected = message("chat.reasoning.set"),
  reasoning_selection_ack = message("chat.reasoning.set_ack"),
  session_start = message("sessions.session_start"),
  session_end = message("sessions.session_end"),
  transition_failed = message("sessions.transition_failed"),
  persistence_failed = message("sessions.persistence_failed"),
}
