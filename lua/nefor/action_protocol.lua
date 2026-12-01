local message = require("nefor.message_type").new

local M = {
  class = "action",
  request = message("action.request"),
  cancel = message("action.cancel"),
  result = message("action.result"),
  stream = message("action.stream"),
}

function M.is_transport(kind)
  return kind == M.request.kind or kind == M.cancel.kind or kind == M.result.kind or kind == M.stream.kind
end

return M
