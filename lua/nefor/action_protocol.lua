local message = require("nefor.message_type").new

local M = {
  class = "action",
  pending_result_kind = "action.result.pending",
  request = message("action.request"),
  cancel = message("action.cancel"),
  result = message("action.result"),
  stream = message("action.stream"),
}

function M.is_transport(kind)
  return kind == M.request.kind or kind == M.cancel.kind or kind == M.result.kind or kind == M.stream.kind
    or kind == M.pending_result_kind
end

return M
