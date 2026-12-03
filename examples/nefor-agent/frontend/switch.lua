-- A switch is private. The only bus message is the existing recorder flush.
local session = require("nefor.session_protocol")
local M = {}

function M.install(options)
  local pending

  options.on_flushed(function(body)
    if not pending or not pending.accepted or pending.flush_id ~= body.request_id then return end
    pending.accepted = false
    if body.error then
      options.failed(body.error)
      return
    end
    options.shutdown()
  end)

  return function(request, disposition)
    if pending then return end
    local rejection = options.check_resume(request.resume)
    if rejection then
      options.reject(request, rejection)
      return
    end
    local flush_id = disposition ~= "unopened" and options.new_id() or nil
    pending = { flush_id = flush_id }
    options.handoff(request, function()
      if disposition == "unopened" then
        options.shutdown()
        return
      end
      pending.accepted = true
      options.publish(session.flush_requested { request_id = flush_id, allow_empty_handoff = true })
    end)
  end
end

return M
