-- Private native writes bypass the bus. Record attempts before forwarding them,
-- whether delivered plainly or with a drain registration.
return function(backend, witness)
  local function trace(peer, payload)
    if peer == backend then
      local body = nefor.json.decode(payload).body
      if body.kind == backend .. '.write.prepare' or body.kind == backend .. '.write.execute'
          or body.kind == backend .. '.write.discard'
          or (body.kind == backend .. '.capability.invoke' and body.capability == 'write_file') then
        witness { kind = body.kind, id = body.id, cwd = body.cwd,
          path = body.args and body.args.path, handle = body.handle }
      end
    end
  end
  local deliver, deliver_action = nefor.engine.deliver, nefor.engine.deliver_action
  nefor.engine.deliver = function(peer, payload)
    trace(peer, payload)
    return deliver(peer, payload)
  end
  if deliver_action then
    nefor.engine.deliver_action = function(peer, scope, payload)
      trace(peer, payload)
      return deliver_action(peer, scope, payload)
    end
  end
end
