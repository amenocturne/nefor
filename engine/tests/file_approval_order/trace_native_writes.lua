-- Private native writes bypass the bus. Record attempts before forwarding them.
return function(backend, witness)
  local deliver = nefor.engine.deliver
  nefor.engine.deliver = function(peer, payload)
    if peer == backend then
      local body = nefor.json.decode(payload).body
      if body.kind == backend .. '.write.prepare' or body.kind == backend .. '.write.execute'
          or body.kind == backend .. '.write.discard'
          or (body.kind == backend .. '.capability.invoke' and body.capability == 'write_file') then
        witness { kind = body.kind, id = body.id, cwd = body.cwd,
          path = body.args and body.args.path, handle = body.handle }
      end
    end
    return deliver(peer, payload)
  end
end
