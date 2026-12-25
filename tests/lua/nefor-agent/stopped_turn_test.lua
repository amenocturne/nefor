-- A person can stop an agent at any moment, also while something is on its way from one of its
-- nodes to the next. Here the four nodes of an agent work with a small copy of what is around
-- them, and the turn is stopped after every single message that the bus had without a stop.
local agents = require("libs.conversation-history")
local conversation = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")
local tool = require("nefor.tool_protocol")

local AGENT = "session/run/reader.llm"
local MODEL = { provider = "p", model = "m" }

-- Where the graph brings what a node gives (mag/lib/nefor/agent.mag).
local EDGES = {
  ["nudges.Out"] = { "compact", "Messages" },
  ["compact.Out"] = { "llm", "Messages" },
  ["compact.Failed"] = { "nudges", "Failed" },
  ["llm.ToolCalls"] = { "tools", "Calls" },
  ["llm.Final"] = { "nudges", "Final" },
  ["llm.Failed"] = { "nudges", "Failed" },
  ["llm.Cancelled"] = { "nudges", "Cancelled" },
  ["tools.Notice"] = { "nudges", "Notice" },
  ["tools.Results"] = { "nudges", "Results" },
}
local PARAMS = {
  nudges = { llm = "reader.llm", waits_for_workflows = false },
  compact = { llm = "reader.llm", model = { constructor = "Profile", value = "current" } },
  llm = { model = { constructor = "Profile", value = "current" }, tools = {}, system = "Be brief.",
    role = { constructor = "None" }, tool_approval_policy = { constructor = "Default" } },
  tools = { tools = {}, tool_approval_policy = { constructor = "Default" },
    workflow_start_tool = { constructor = "None" }, workflow_results = "reader.tools.workflow_results" },
}
local SERVICES = {
  limits = { invalid_answers = 3 },
  compaction_policy = { soft_percent = 60, step_percent = 10, hard_percent = 90 },
  model_context = require("libs.model-context").new { result_bytes = 1000, round_bytes = 3000 },
  system_prompt = function(config) return config.system end,
  project_notice = function() end,
}

-- `slowly`: the provider and the tools answer only when nothing else is left on the bus.
local function start(slowly)
  local bus, waiting = {}, {}
  local world = { bus = bus, ends = {}, histories = agents.new() }
  local nodes, firings = {}, 0

  local function say(message) bus[#bus + 1] = message end

  local function fire(name, port, value)
    firings = firings + 1
    say { kind = "graph.node." .. name, run_id = "run", node_id = "reader." .. name, firing_id = "f" .. firings,
      params = PARAMS[name], input = { constructor = port, value = value },
      context = { session_id = "session", scope = "scope", model_snapshot = { profiles = { current = MODEL } } } }
  end

  -- === What is around the nodes ===

  -- An answer to `request`, which a cancel can still overtake when it comes slowly.
  local function answer(request, message)
    if not slowly then return say(message) end
    waiting[#waiting + 1] = { id = request.request_id or request.id, message = message }
  end

  local function take_back(id)
    for i, late in ipairs(waiting) do
      if late.id == id then return table.remove(waiting, i) end
    end
  end

  local function model_event(request, fields)
    fields.kind, fields.provider = provider.event.kind, request.provider
    fields.request_id, fields.conversation_id = request.request_id, request.conversation_id
    answer(request, fields)
  end

  local on = {}

  on["graph.node.done"] = function(message)
    assert(not message.error, message.error)
    for _, output in ipairs(message.outputs) do
      local edge = EDGES[output.wire:match("^nefor%.(.+)$")]
      if edge then fire(edge[1], edge[2], output.value) else table.insert(world.ends, output) end
    end
  end

  -- A prompt leads to two calls, and their results to the answer. With the calls of the first
  -- turn the conversation is full.
  on[provider.generate.kind] = function(request)
    local last = request.messages[#request.messages]
    local calls = nefor.json.mark_array({})
    if last.role == "user" then
      for i = 1, 2 do calls[i] = { id = last.content .. i, name = "echo", arguments = {} } end
    end
    model_event(request, { event = "completed",
      message = { role = "assistant", content = #calls > 0 and "" or "Done.", tool_calls = calls },
      latest_response_usage = { kind = "completed_response", total_tokens = last.content == "one" and 95 or 20 } })
  end

  on[conversation.compaction_prepare_request.kind] = function(request)
    say(conversation.compaction_prepared { request_id = request.request_id, outcome = { kind = "Ready",
      regular_window = 100, used = agents.used(world.histories, request.conversation_id) } })
  end
  on[provider.compact.kind] = function(request) model_event(request, { event = "compacted", checkpoint = "short" }) end
  on[provider.cancel.kind] = function(request) take_back(request.request_id) end

  -- The first of the two calls runs already when somebody can stop it, and the second waits.
  on[tool.invoke.kind] = function(call)
    answer(call, tool.result { id = call.id, output = "said it" })
  end
  on[tool.cancel.kind] = function(call)
    if waiting[#waiting] and waiting[#waiting].id == call.id and take_back(call.id) then
      say(tool.result { id = call.id, error = "refused" })
    end
  end

  -- === The bus ===

  for _, name in ipairs { "nudges", "compact", "llm", "tools" } do
    nodes[#nodes + 1] = require("nodes." .. name).new(say, SERVICES)
  end

  -- Everybody gets the next message. False when there is none any more.
  function world.step()
    if #bus == 0 and #waiting > 0 then say(table.remove(waiting, 1).message) end
    local message = table.remove(bus, 1)
    if not message then return false end
    world.last = message
    agents.observe(world.histories, message)
    if on[message.kind] then on[message.kind](message) end
    for _, receive in ipairs(nodes) do receive(message) end
    return true
  end

  function world.prompt(text) fire("nudges", "Prompt", text) end

  function world.stop()
    for name in pairs(PARAMS) do
      say { kind = "graph.node.cancel", reason = "interrupt", run_id = "run", node_id = "reader." .. name }
    end
  end

  function world.messages() return agents.context(world.histories, AGENT).messages end
  return world
end

local function way(ended) return ended.wire:match("[^.]+$") end

-- What a service takes: the prompt has an answer at the end, and every call its result.
local function check_conversation(messages, prompt)
  local open, prompts = {}, 0
  for _, message in ipairs(messages) do
    if message.role == "user" and message.content == prompt then prompts = prompts + 1 end
    for _, call in ipairs(message.tool_calls or {}) do open[call.id] = true end
    if message.role == "tool" then
      assert(open[message.tool_call_id], "a result without its call")
      open[message.tool_call_id] = nil
    else
      assert(#(message.tool_calls or {}) > 0 or not next(open), "a call without its result")
    end
  end
  assert(prompts == 1, ("the prompt is there %d times"):format(prompts))
  local last = messages[#messages]
  assert(last.role == "assistant" and #(last.tool_calls or {}) == 0, "the turn has no last word")
end

-- What nobody may begin once the nodes have heard of the stop.
local BEGINS = { [provider.generate.kind] = true, [provider.compact.kind] = true, [tool.invoke.kind] = true }

-- A turn that is stopped after `count` messages, and a second one. Returns how the first ended,
-- or nothing when it had ended before.
local function stop_after(count, slowly)
  local world = start(slowly)
  world.prompt("one")
  for _ = 1, count do assert(world.step()) end
  if #world.ends > 0 then return nil end
  world.stop()

  local said_before -- what was on the bus already when the nodes heard of the stop
  repeat
    local next_one = world.bus[1]
    if next_one and next_one.kind == conversation.turn_stopped.kind then
      said_before = {}
      for _, message in ipairs(world.bus) do said_before[message] = true end
    end
    local more = world.step()
    if more and said_before and BEGINS[world.last.kind] then
      assert(said_before[world.last], world.last.kind .. " after the stop")
    end
  until not more
  assert(#world.ends == 1, ("the turn ended %d times"):format(#world.ends))
  check_conversation(world.messages(), "one")
  local ended = way(world.ends[1])

  world.prompt("two")
  while world.step() do end
  assert(#world.ends == 2 and way(world.ends[2]) == "Final" and world.ends[2].value == "Done.")
  check_conversation(world.messages(), "two")
  return ended
end

for _, slowly in ipairs { false, true } do
  local count, ways = 0, {}
  while true do
    local ok, ended = pcall(stop_after, count, slowly)
    assert(ok, ("stopped after %d messages, slowly %s: %s"):format(count, tostring(slowly), tostring(ended)))
    if not ended then break end
    ways[ended] = (ways[ended] or 0) + 1
    count = count + 1
  end
  -- A stop that comes together with the answer changes nothing.
  assert(count > 25 and ways.Cancelled > 20 and ways.Final >= 1 and not ways.Failed,
    ("%d messages, %s"):format(count, nefor.json.encode(ways)))
end

-- An answer broke off, and the user stops the turn before the model says anything again. They have
-- read what there was of it, so that stays in the conversation.
do
  local said = {}
  local receive = require("nodes.llm").new(function(message) said[#said + 1] = message end, SERVICES)
  receive { kind = "graph.node.llm", run_id = "run", node_id = "reader.llm", firing_id = "f", params = PARAMS.llm,
    input = { constructor = "Messages", value = { turn = "t", messages = { { role = "user", content = "Go." } } } },
    context = { session_id = "session", scope = "scope", model_snapshot = { profiles = { current = MODEL } } } }
  local request_id = said[#said].request_id
  for _, event in ipairs { { event = "text_delta", text = "The first " }, { event = "text_delta", text = "ha" }, { event = "retry" } } do
    event.request_id = request_id
    receive(provider.event(event))
  end
  receive(conversation.turn_stopped { turn = "t" })
  assert(said[#said].kind == provider.cancel.kind and said[#said].partial.content == "The first ha")
end
