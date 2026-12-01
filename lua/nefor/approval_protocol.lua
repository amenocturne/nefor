-- The gate question and the validator’s translated popup stay distinct.
local message = require("nefor.message_type").new

return {
  gate_permission_requested = message("chat.tool.permission_request"),
  permission_closed = message("chat.tool.permission_closed"),
  permission_decided = message("tool.permission_response"),
  permission_requested = message("chat.tool.popup_request"),
}
