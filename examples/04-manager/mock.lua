-- Only the model is scripted. Its calls cross the same boundary as a
-- live model's, and the next answer depends on what the tool returned.
local repair = [[import nefor.workflow.{compile_graph}
import `03-workshop`.main as workshop
compile_graph(workshop.workflow)]]
local reflect = [[import nefor.workflow.{>>>, compile_graph}
import club.{diary}
import manager.{agent}
compile_graph(diary >>> agent("reader", "What changed at the door?"))]]

return function(messages, done, id)
  local last = messages[#messages]
  local function say(text) done { role = "assistant", content = text } end
  if last.role == "tool" then return say("The Last Laugh reports: " .. last.content) end
  if id == "reader" then
    local day = last.content:match("(%a+): the doorman refused")
    return say(day and ("The door policy changed on " .. day .. ".") or "No change recorded.")
  end
  if not last.content:find("diary", 1, true) and not last.content:find("repair", 1, true) then
    return say("Try repair or diary.")
  end
  local program = last.content:find("diary", 1, true) and reflect or repair
  done { role = "assistant", content = "", tool_calls = {
    { id = "call-" .. #messages, name = "mag", arguments = { program = program } },
  } }
end
