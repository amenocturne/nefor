-- Each reader folds chunk provenance in its own delivery order. The opening
-- can outlast a chunk: live traffic between chunks is not saved history.
local protocol = require("nefor.session_protocol")
local M = {}

function M.reader()
  local opening_id
  local in_chunk = false
  return function(kind, body)
    local id = body and body.resume_id
    if kind == protocol.replay_start.kind then
      if in_chunk or id ~= opening_id then return true end
      in_chunk = true
      return true, "start"
    elseif kind == protocol.replay_end.kind then
      -- An old end (including an untagged one) cannot let the next saved
      -- request escape the current chunk. Mark ignored controls historical.
      if not in_chunk or id ~= opening_id then return true end
      in_chunk = false
      return false, "end"
    elseif not in_chunk then
      if kind == protocol.session_start.kind then
        opening_id = id
      elseif (kind == protocol.resume_ended.kind or kind == protocol.transition_failed.kind)
          and id == opening_id then
        opening_id = nil
      elseif kind == protocol.session_end.kind then
        opening_id = nil
      end
    end
    return in_chunk
  end
end

return M
