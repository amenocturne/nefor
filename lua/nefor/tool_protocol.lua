-- Tool source, gate, and native capability messages keep their wire spellings.
local message = require("nefor.message_type").new

local M = {
  advertise = message("tools.advertise"),
  registered = message("tool.register"),
  prepare = message("tool.prepare"),
  prepared = message("tool.prepared"),
  invoke = message("tool.invoke"),
  cancel = message("tool.cancel"), -- don't start it any more
  kill = message("tool.kill"),     -- also stop it if it runs
  result = message("tool.result"),
  stream = message("tool.stream"),
  action_scope_entered = message("tool.action_scope_entered"),
  instruction_memory_recorded = message("tool.instruction.memory_recorded"),
  set_mode = message("tool-gate.set_mode"),
  mode_changed = message("tool-gate.mode_changed"),
  advertise_error = message("tool-gate.advertise_error"),
  capability_invoke = message("capability.invoke"),
  pending_result_kind = "tool.result.pending",

  -- What a model reads as the result of a call that ended without one. Such a result is
  -- `unanswered`, or there is none, since nefor itself was cut off.
  CUT_OFF = "This tool was stopped halfway, so its work may be not done/partially done/fully done. "
    .. "Check before you run it again.",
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
