-- Private native writes bypass the bus. Record attempts before forwarding them,
-- whether delivered plainly or with a drain registration. Rows keep the names
-- `<backend>.write.<operation>` and `<backend>.capability.invoke`.
return function(actors, backend, witness)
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
  for _, spec in ipairs(actors) do
    if spec.name == backend then
      local function write(payload, child)
        trace(backend, payload)
        return child:write(payload)
      end
      if spec.child then
        local child = spec.child
        spec.child = { write = function(_, line) return write(line, child) end }
      else
        spec.watch_write = write
      end
      return
    end
  end
  error("missing backend " .. backend)
end
