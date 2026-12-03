-- Tool source, gate, and native capability messages keep their wire spellings.
local message = require("nefor.message_type").new

local M = {
  advertise = message("tools.advertise"),
  registered = message("tool.register"),
  prepare = message("tool.prepare"),
  prepared = message("tool.prepared"),
  invoke = message("tool.invoke"),
  cancel = message("tool.cancel"),
  result = message("tool.result"),
  stream = message("tool.stream"),
  action_scope_entered = message("tool.action_scope_entered"),
  instruction_memory_recorded = message("tool.instruction.memory_recorded"),
  set_mode = message("tool-gate.set_mode"),
  mode_changed = message("tool-gate.mode_changed"),
  capability_invoke = message("capability.invoke"),
  capability_cancel = message("capability.cancel"),
  capability_result = message("capability.result"),
  pending_result_kind = "tool.result.pending",
  capability_stream = message("capability.stream"),
}

-- Settlement is selected by field presence, not the diagnostic's text.
function M.has_error(result)
  return result.error ~= nil
end

function M.addressed(peer, value)
  return message(peer .. "." .. value.kind)
end

-- Observers that already accept any peer-qualified kind need only the suffix.
-- Receivers with a known peer should compare its addressed kind instead.
function M.has_addressed_kind(kind, value)
  local suffix = "." .. value.kind
  return kind:sub(-#suffix) == suffix
end

return M
