-- A user of the lead, who says a few things, each when the turn before it has ended. A turn is
-- stopped while the model works, while a tool does, while the conversation is compacted, and
-- while the prompt is on its way to the model. How each turn ended is kept in outcomes.jsonl.
local bus, json = nefor.bus, nefor.json

local SAID = { "one", "two", "three", "four", "five", "six", "seven" }

local function on(kind, act)
  bus.on_event(kind, function(entry) act(json.decode(entry.payload).body) end)
end

local function keep(line)
  local file = assert(io.open("outcomes.jsonl", "a"))
  file:write(json.encode(line), "\n")
  file:close()
end

local function start()
  local emit_as = require("core.envelope").emit_as
  local function say(body) emit_as("test", nil, body) end
  local count = 0
  local on_its_way = false -- whether the sixth prompt was

  local function say_next()
    count = count + 1
    if SAID[count] then say { kind = "chat.input.submit", text = SAID[count], submission_id = "said-" .. count } end
  end
  say_next()

  local answer -- the last text of the model
  on("conversation.provider.event", function(body)
    if body.event == "completed" then answer = body.message.content end
  end)
  on("conversation.turn_ended", function(body)
    keep { how = body.how, said = body.how == "Final" and answer or "", error = body.error }
    say_next()
  end)

  local function stop_turn() say { kind = "chat.interrupt" } end
  on("conversation.provider.invoke", function(body)
    local last = body.messages[#body.messages]
    if last.content == "two" then stop_turn() end
  end)
  -- The nudges node is about to pass the sixth prompt on.
  on("mag.actor_busy", function(body)
    if body.id == "lead.nudges" and SAID[count] == "six" and not on_its_way then
      on_its_way = true
      stop_turn()
    end
  end)
  local compacting = false
  on("conversation.provider.compact", function()
    if not compacting then stop_turn() end
    compacting = true
  end)
  on("basic-tools.file.execute", function(body)
    if body.args.path == "silent.txt" then stop_turn() end
  end)
end

return function(phase, value)
  if phase == "session-open" then start() end
  -- A file tool that never replies to the fourth prompt.
  if phase == "actor-start" then
    for _, actor in ipairs(value) do
      if actor.name == "basic-tools" then
        actor.watch_write = function(line, program)
          if line:find("silent.txt", 1, true) then return true end
          return program:write(line)
        end
      end
    end
  end
  return value
end
