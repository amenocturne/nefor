-- Lua NCP runtime observations, with their current wire spellings.
local message = require("nefor.message_type").new

return {
  delivery_failed = message("ncp.delivery_failed"),
}
