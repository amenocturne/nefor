-- Record every live row as it is appended.
return function(phase, value)
  if phase ~= "session-opening" then return value end
  local json = nefor.json
  nefor.bus.on_entry(function(entry, before_attachment)
    if before_attachment or entry.historical then return end
    local f = assert(io.open('raw-append-bus.jsonl', 'ab'))
    assert(f:write(json.encode({ts=entry.ts,origin=entry.origin,target=entry.target,payload=entry.payload}), '\n'))
    assert(f:close())
  end)
  return value
end
