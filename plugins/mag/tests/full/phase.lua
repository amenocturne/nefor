-- Only the request tells whether the implementer's text is a patch or the final report.
local function variant(name, value) return { constructor = name, value = value } end

return function(input)
  local request, answer = input[1], input[2]
  if answer.constructor == "Error" then return variant("Finished", variant("AgentFailed", answer.value)) end
  if request.constructor == "Reflect" then return variant("Finished", variant("Stuck", answer.value)) end
  return variant("Submitted", answer.value)
end
