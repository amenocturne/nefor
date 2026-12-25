-- Lets the delayed workflow finish once the turn that started it is over. The end of that turn can
-- follow the next prompt, so the hook waits for its answer first.
return function(phase, value)
  if phase ~= "actor-start" then return value end
  local answered = false
  nefor.bus.on_event("conversation.provider.event.reported", function(entry)
    local body = nefor.json.decode(entry.payload).body
    local text = body.event == "completed" and body.text
    if type(text) == "string" and text:match("^Still running: .+") then answered = true end
  end)
  nefor.bus.on_event("mag.host.outcome", function()
    if not answered then return end
    answered = false
    local workspace = assert(os.getenv("NEFOR_FLOW_WORKSPACE"))
    assert(io.open(workspace .. "/directory-probe/delayed-release", "w")):close()
  end)
  return value
end
