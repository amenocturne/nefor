-- Seal a Sessions actor's journal in a test without a bus: the final flush
-- request it publishes is handed straight back to it, as the bus would.
return function(sessions)
  local send = nefor.engine.send
  local ok, err
  nefor.engine.send = function(payload, target)
    sessions.receive_msg { origin = "step", target = target, payload = payload }
    return 1
  end
  sessions.finish_after_flush(function(done, why) ok, err = done, why end)
  nefor.engine.send = send
  return ok, err
end
