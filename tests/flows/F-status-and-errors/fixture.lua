-- With BUGS=1, two bugs that each show once: in an actor's handler for the first prompt, and in the
-- chat's own view while `/usage` is being typed.
return function(phase, value)
  if os.getenv("BUGS") ~= "1" then return value end
  local raised = false
  if phase == "composition-start" then
    nefor.bus.on_event("chat.input.submit", function()
      if raised then return end
      raised = true
      error("fixture: the actor has a bug", 0)
    end)
  elseif phase == "chat-view" then
    return function(state, ...)
      if not raised and state.input_value == "/usage" then
        raised = true
        error("fixture: the view has a bug", 0)
      end
      return value(state, ...)
    end
  end
  return value
end
