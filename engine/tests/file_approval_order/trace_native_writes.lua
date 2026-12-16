-- Private native writes bypass the bus. Record attempts before forwarding them,
-- whether delivered plainly or with a drain registration. Rows keep the names
-- `<backend>.write.<operation>` and `<backend>.capability.invoke`.
return function(backend, witness)
  local function trace(peer, payload)
    if peer == backend then
      local line = nefor.json.decode(payload)
      if line.operation == 'write.prepare' or line.operation == 'write.execute'
          or line.operation == 'write.discard' or line.operation == 'write_file' then
        local kind = line.operation == 'write_file' and 'capability.invoke' or line.operation
        witness { kind = backend .. '.' .. kind, id = line.id, cwd = line.cwd,
          path = line.args and line.args.path, handle = line.handle }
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
