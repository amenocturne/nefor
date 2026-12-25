-- Bugs that each show once: when the file tools get a call, and when the provider gets a request.
local function raise_once(actors, name, kind, text, bug)
  local raised = false
  for _, actor in ipairs(actors) do
    if actor.name == name then
      local receive = actor.receive_msg
      actor.receive_msg = function(entry)
        if not raised and entry.payload:find(kind, 1, true) and entry.payload:find(text, 1, true) then
          raised = true
          error("fixture: " .. bug, 0)
        end
        return receive(entry)
      end
    end
  end
end

return function(phase, value)
  if phase == "actor-start" then
    raise_once(value, "basic-tools", "basic-tools.file.execute", "notes.txt", "the file tools have a bug")
    raise_once(value, "mock-plugin", "conversation.provider.invoke", "Never mind", "the provider has a bug")
  end
  return value
end
