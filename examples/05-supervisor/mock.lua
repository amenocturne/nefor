-- Our manager knows a cheaper way to run the club. Like the manager
-- in the last example it speaks only in words and calls of mag(program).
local replacement = assert(nefor.fs.read(NEFOR_CONFIG_DIR .. "/guarded.mag"))
local doorman = [[import nefor.workflow.{>>>, source, compile_graph}
import manager.{agent}
compile_graph(source("guest", "Which table is free?") >>> agent("doorman", "Check the room."))]]

return function(messages, done, _, _, is_lead)
  local function say(text)
    done { role = "assistant", content = text }
  end
  local function mag(program)
    done { role = "assistant", content = "", tool_calls = {
      { id = "call-" .. #messages, name = "mag", arguments = { program = program } },
    } }
  end

  if not is_lead then return say("the table by the piano") end
  local guest = messages[1].content:match("Remember (.-)%.")
  local last = messages[#messages]
  if #messages == 1 then return mag(replacement) end
  if last.role == "tool" then
    if last.content == "Proposed" then return say("I propose a limit on model calls.") end
    local table_name = nefor.json.decode(last.content)
    if not table_name then return done(nil, last.content) end
    return say("Seat " .. guest .. " at " .. table_name .. ".")
  end
  if last.content:find("doorman") then return mag(doorman) end
  say("Our guest was " .. guest .. ".")
end
