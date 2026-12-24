local message = require("nefor.message_type").new

return {
  pending_result_kind = "action.result.pending",
  request = message("action.request"),
  cancel = message("action.cancel"),
  result = message("action.result"),
  stream = message("action.stream"),
}
