-- Leaving this session for another one, which another engine runs:
--
--   1. a session to resume is checked; if it can't be, the chat says why
--   2. the terminal is told which session comes next, and accepts
--   3. the recorder writes the rest of this session
--   4. this engine stops, and the nefor program starts the next one
--
-- Nothing about it goes on the bus but the request to the recorder.
local session = require("nefor.session_protocol")
local M = {}

function M.install(options)
  local pending -- the person has chosen a session, and there is no way back

  options.on_flushed(options.shutdown) -- step 3 is done

  -- `disposition` is "unopened" when this session never opened: step 3 has
  -- nothing to write.
  return function(request, disposition)
    if pending then return end
    local problem = options.check_resume(request.resume)
    if problem then return options.refuse(problem) end
    pending = true
    options.handoff(request, function()
      if disposition == "unopened" then return options.shutdown() end
      options.publish(session.flush_requested { request_id = options.new_id(), allow_empty_handoff = true })
    end)
  end
end

return M
