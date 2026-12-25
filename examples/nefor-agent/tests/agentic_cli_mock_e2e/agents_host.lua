-- Starts the graph of chat.mag beside the lead's, and says a few things to it, each when the
-- turn before it has ended. A turn is stopped while the model works, while a tool does, while the
-- conversation is compacted, and while the prompt is on its way to the model. How each turn
-- ended is kept in outcomes.jsonl.
local bus, json = nefor.bus, nefor.json

local LOAD, RUN = "test-load", "test-chat"
local SAID = { "one", "two", "three", "four", "five", "six", "seven" }

local function on(kind, act)
  bus.on_event(kind, function(entry) act(json.decode(entry.payload).body) end)
end

local function keep(line)
  local file = assert(io.open("outcomes.jsonl", "a"))
  file:write(json.encode(line), "\n")
  file:close()
end

-- What the user of the test says is for the test's graph only, and everything else for the lead.
local function separate(actors)
  for _, actor in ipairs(actors) do
    local is_lead, receive = actor.name == "agentic-loop", actor.receive_msg
    if is_lead or actor.name == "mag-user" then
      actor.receive_msg = function(entry)
        local message = json.decode(entry.payload)
        local of_chat = message.body and message.body.kind:find("^chat%.")
        if of_chat and (message.from == "test") == is_lead then return end
        return receive(entry)
      end
    end
  end
end

local function start()
  local emit_as = require("core.envelope").emit_as
  local function say(body) emit_as("test", nil, body) end
  -- MAG lets only the lead's host start a graph whose tools count as the lead's.
  local function tell_mag(body) emit_as("agentic-loop", "mag", body) end
  local build, opening -- what the lead's host asked of MAG
  local count = 0
  local on_its_way = false -- whether the sixth prompt was

  local function say_next()
    count = count + 1
    if SAID[count] then say { kind = "chat.input.submit", text = SAID[count], submission_id = "said-" .. count } end
  end

  on("mag.build", function(body) build = build or body end)
  on("mag.execute", function(body)
    if opening then return end
    opening = body
    tell_mag { kind = "mag.load", id = LOAD, entry = "chat.mag", module_roots = build.module_roots,
      source_dir = nefor.engine.cwd(), keep = true }
  end)
  on("mag.loaded", function(body)
    if body.in_reply_to ~= LOAD then return end
    tell_mag { kind = "mag.execute", id = RUN, run_id = RUN, run_name = "chat", principal = "lead", kept = body.hash,
      conversation_id = opening.conversation_id, session_id = opening.session_id,
      model_snapshot = opening.model_snapshot }
    say_next()
  end)
  on("mag.error", keep)

  local answer -- the last text of the model
  on("conversation.provider.event", function(body)
    if body.event == "completed" and body.conversation_id:find(RUN, 1, true) then answer = body.message.content end
  end)
  on("conversation.turn_ended", function(body)
    if not body.conversation_id:find(RUN, 1, true) then return end
    keep { how = body.how, said = body.how == "Final" and answer or "", error = body.error }
    say_next()
  end)

  local function stop_turn() say { kind = "chat.interrupt" } end
  on("conversation.provider.invoke", function(body)
    local last = body.messages and body.messages[#body.messages]
    if last and last.content == "two" then stop_turn() end
  end)
  -- The nudges node is about to pass the sixth prompt on.
  on("mag.actor_busy", function(body)
    if body.run_id == RUN and body.id == "reader.nudges" and SAID[count] == "six" and not on_its_way then
      on_its_way = true
      stop_turn()
    end
  end)
  local compacting = false
  on("conversation.provider.compact", function()
    if not compacting then stop_turn() end
    compacting = true
  end)
  -- The gate has allowed the call, so it goes to its end.
  on("lead-workflow.tool.invoke", stop_turn)
end

return function(phase, value)
  if phase == "actor-start" then
    separate(value)
    start()
  end
  return value
end
