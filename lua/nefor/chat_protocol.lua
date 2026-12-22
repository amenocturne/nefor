-- Shared chat message types, with their current wire spellings.
local message = require("nefor.message_type").new

return {
  submitted = message("chat.input.submit"),
  nudged = message("chat.steer"),
  cancel_requested = message("chat.interrupt"),
  -- Still distinct from cancel_requested on the wire and in the receiver.
  interrupt_all = message("chat.interrupt_all"),
  surface_ready = message("chat.surface.ready"),
  error_appended = message("chat.error.append"),
  instruction_notice = message("chat.instruction.notice"),
  graph_result_appended = message("chat.graph_result.append"),
  popup = message("chat.popup"),
  toast = message("chat.toast"),
  exit_timeout = message("chat.exit_timeout"),
  escape_timeout = message("chat.escape_timeout"),
  workflows_terminate_requested = message("chat.workflows.terminate_requested"),
  model_list_requested = message("chat.model.list_requested"),
  models_listed = message("chat.models.listed"),
  models_list_failed = message("chat.models.list_failed"),
  auth_set = message("chat.auth.set"),
  auth_status = message("chat.auth.status"),
  login_requested = message("chat.login_requested"),
  logout_requested = message("chat.logout_requested"),
  compaction_requested = message("chat.compaction.request"),
  compaction_failed = message("chat.compaction.failed"),
  compaction_commit = message("chat.compaction.commit"),
}
