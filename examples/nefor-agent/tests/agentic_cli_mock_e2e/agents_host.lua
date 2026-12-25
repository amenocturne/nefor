-- Starts the graph of chat.mag beside the lead's, as the lead's host does with its own, and
-- says a few things to it, each when the turn before it has ended. A turn is cancelled while the
-- model works, while a tool does, while the conversation is compacted for the first time, and
-- while the prompt is on its way to the model.
-- What the graph gives back is kept in outcomes.jsonl.
local bus, json = nefor.bus, nefor.json

local BINDING, LOAD, RUN = "test-binding", "test-load", "test-chat"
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
  -- MAG lets only the lead's host start a graph whose tools count as the lead's.
  local function tell_mag(body) emit_as("agentic-loop", "mag", body) end
  local build, opening -- what the lead's host asked of MAG
  local count = 0
  local on_its_way = false -- whether the sixth prompt was

  local function say_next()
    count = count + 1
    if not SAID[count] then return end
    tell_mag { kind = "mag.host.input", id = "said-" .. count, run_id = RUN, session_id = opening.session_id,
      host_binding = BINDING, port = "person",
      packet = { occurrence = count, value = { constructor = "Prompt", value = SAID[count] } } }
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
      conversation_id = opening.conversation_id, session_id = opening.session_id, host_binding = BINDING,
      model_snapshot = opening.model_snapshot }
  end)
  on("mag.error", keep)
  on("mag.run_started", function(body) if body.run_id == RUN then say_next() end end)
  on("mag.host.outcome", function(body)
    if body.host_binding ~= BINDING then return end
    keep(body.packet.value)
    say_next()
  end)
  local function cancel_turn() tell_mag { kind = "mag.interrupt_run", run_id = RUN } end
  on("conversation.provider.invoke", function(body)
    local last = body.messages and body.messages[#body.messages]
    if last and last.content == "two" then cancel_turn() end
  end)
  -- The nudges node is about to pass the sixth prompt on.
  on("mag.actor_busy", function(body)
    if body.run_id == RUN and body.id == "reader.nudges" and SAID[count] == "six" and not on_its_way then
      on_its_way = true
      cancel_turn()
    end
  end)
  local compacting = false
  on("conversation.provider.compact", function()
    if not compacting then cancel_turn() end
    compacting = true
  end)
  -- The gate has allowed the call, so it goes to its end.
  on("lead-workflow.tool.invoke", cancel_turn)
end

return function(phase, value)
  if phase == "actor-start" then start() end
  return value
end
