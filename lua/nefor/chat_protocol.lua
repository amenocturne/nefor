-- Chat input and control message types, with their current wire spellings.
local message = require("nefor.message_type").new

return {
  submitted = message("chat.input.submit"),
  nudged = message("chat.steer"),
  cancel_requested = message("chat.interrupt"),
  -- Still distinct from cancel_requested on the wire and in the receiver.
  interrupt_all = message("chat.interrupt_all"),
}
