-- nodes/compact.lua of the example: what goes on to the model and what is asked for before.
-- The window has 100 tokens here, so that a number of tokens is a percentage.
local compact = require("nodes.compact")

local THRESHOLDS = { soft_percent = 60, step_percent = 10, hard_percent = 90 }
local PROFILE = { provider = "p", model = "small" }

local function eq(actual, expected)
  if actual ~= expected then error(("expected %s, got %s"):format(tostring(expected), tostring(actual)), 2) end
end

-- A node with its graph, its provider and the bus between them. `asked` is what it last put on
-- the bus, and `given` the outputs of its last answer by their name.
local function agent(policy)
  local node = { asked = nil, given = nil, asks = 0 }
  local firings = 0
  local receive = compact.new(function(message)
    if message.kind == "conversation.added" then
      node.written_down = message
    elseif message.kind ~= "graph.node.done" then
      node.asked, node.asks = message, node.asks + 1
    else
      assert(not node.given, "a firing has one answer")
      assert(not message.error, message.error)
      node.given = {}
      for _, output in ipairs(message.outputs) do node.given[output.wire:match("[^.]+$")] = output.value end
    end
  end, { compaction_policy = policy or THRESHOLDS, has_provider = function(name) return name ~= "gone" end })

  local function fire(constructor, value)
    firings, node.given = firings + 1, nil
    receive { kind = "graph.node.compact", run_id = "run", node_id = "reader.compact", firing_id = "f" .. firings,
      params = { llm = "reader.llm", model = { constructor = "Profile", value = "current" } },
      context = { session_id = "session", model_snapshot = { profiles = { current = PROFILE } } },
      input = { constructor = constructor, value = value } }
  end

  -- Every one of these rounds is a turn of its own.
  function node.messages(...)
    node.turn = "turn " .. firings
    fire("Messages", { turn = node.turn, messages = { ... } })
  end
  function node.options(options) fire("Options", options) end
  function node.compact() fire("Compact", nil) end
  function node.prepared(outcome)
    receive { kind = "conversation.compaction.prepared", request_id = node.asked.request_id, outcome = outcome }
  end
  -- The messages of the next request, when the conversation has `used` so much.
  function node.next(used, ...)
    node.messages(...)
    node.prepared { kind = "Ready", regular_window = 100, used = used }
  end
  function node.event(event, fields)
    local body = { kind = "conversation.provider.event", event = event, request_id = node.compaction }
    for name, value in pairs(fields or {}) do body[name] = value end
    receive(body)
  end
  function node.hear(message) receive(message) end
  function node.stop() receive { kind = "conversation.turn_stopped", turn = node.turn } end
  function node.interrupt()
    receive { kind = "graph.node.cancel", reason = "interrupt", run_id = "run", node_id = "reader.compact" }
  end
  function node.close()
    receive { kind = "graph.node.cancel", reason = "retired", run_id = "run", node_id = "reader.compact" }
  end
  function node.compacts()
    eq(node.asked.kind, "conversation.provider.compact")
    eq(node.given, nil)
    node.compaction = node.asked.request_id
  end
  return node
end

local function said(text) return { role = "user", content = text } end
local function result(id, name) return { role = "tool", tool_call_id = id, tool_name = name, content = name .. " did it" } end
local FAILED = { error = { code = "no_luck", message = "the service is away", outcome = "unknown" } }

local function texts(messages)
  local list = {}
  for i, message in ipairs(messages) do list[i] = message.content end
  return table.concat(list, " | ")
end

-- Below the soft limit everything goes on as it came.
local node = agent()
node.messages(said("hello"))
eq(node.asked.kind, "conversation.compaction.prepare.request")
eq(node.asked.conversation_id, "session/run/reader.llm")
eq(node.asked.model, "small")
node.prepared { kind = "Ready", regular_window = 100 }
eq(texts(node.given.Out.messages), "hello")
node.next(59, said("again"))
eq(texts(node.given.Out.messages), "again")

-- From there on the model is told, and once more after each step.
local function is_told(used)
  node.next(used, said("more"))
  local messages = node.given.Out.messages
  local last = messages[#messages]
  eq(last.role == "system", #messages == 2)
  if last.role ~= "system" then return false end
  assert(last.content:find("^Context usage is " .. used .. "%% of the regular 100%-token window") and last.until_compacted)
  return true
end
eq(is_told(63), true)
eq(is_told(69), false)
eq(is_told(74), true)
eq(is_told(89), true)
eq(is_told(89), false)

-- At the hard limit it is compacted first. The answer after it says how full it is now.
local function gets_full()
  node.next(90, said("one more"))
  node.compacts()
  eq(node.asked.conversation_id, "session/run/reader.llm")
  eq(node.asked.invocation.actor_id, "reader.compact")
end
gets_full()
node.event("compacted", { checkpoint = {} })
eq(texts(node.given.Out.messages), "one more")
eq(is_told(63), true)
gets_full()
node.event("compacted", { checkpoint = {} })
node.next(95, said("too much"))
eq(node.given.Failed.code, "compaction_no_progress")
eq(texts(node.written_down.messages), "too much")
-- It isn't given up for good, and what didn't go on is a part of the conversation already.
node.next(95, said("try again"))
node.compacts()
node.event("compacted", { checkpoint = {} })
eq(texts(node.given.Out.messages), "try again")

-- A compaction that fails at the hard limit ends the turn, and is tried again in the next one.
node.next(10, said("better"))
gets_full()
node.event("failed", FAILED)
eq(node.given.Failed.message, "the service is away")
eq(node.given.Failed.outcome, nil)
eq(texts(node.written_down.messages), "one more")
gets_full()
node.event("compacted", { checkpoint = {} })
eq(texts(node.given.Out.messages), "one more")

-- The model asks for one itself. Its results come in the order of its calls.
node = agent()
node.next(20, result("a", "self_compact"), result("b", "echo"))
eq(node.asked.kind, "conversation.compaction.prepare.request")
assert(texts(node.given.Out.messages):find("^The conversation was not compacted, because it isn't needed yet.* | echo did it$"))
local shared = result("a", "self_compact")
node.next(65, shared, result("b", "echo"))
node.compacts()
node.event("compacted", { checkpoint = {} })
assert(texts(node.given.Out.messages):find("^The conversation was compacted.* | echo did it$"))
eq(node.given.Out.messages[1].tool_call_id, "a")
eq(shared.content, "self_compact did it")
node.next(65, result("c", "self_compact"))
node.compacts()
node.event("failed", FAILED)
eq(texts(node.given.Out.messages), "[tool error] The conversation was not compacted: the service is away")

-- A person stops the turn meanwhile. The provider hears so, and the messages go on: the llm node
-- writes them down.
local STOPPED = "[tool error] The conversation was not compacted: the turn was stopped"
node.next(95, result("d", "self_compact"))
node.compacts()
node.stop()
eq(node.asked.kind, "conversation.provider.cancel")
eq(node.asked.request_id, node.compaction)
eq(node.given, nil)
local cancelled = node.asked
node.hear(cancelled)
eq(texts(node.given.Out.messages), STOPPED)
eq(node.given.Out.turn, node.turn)
node.given = nil
node.event("compacted", { checkpoint = {} })
eq(node.given, nil)
node.next(20, said("go on"))
eq(texts(node.given.Out.messages), "go on")
-- The same with a checkpoint that is on the bus before the cancel. It counts.
node.next(95, result("e", "self_compact"))
node.compacts()
node.stop()
cancelled = node.asked
node.event("compacted", { checkpoint = {} })
assert(texts(node.given.Out.messages):find("^The conversation was compacted.[^|]*$"))
node.given = nil
node.hear(cancelled)
eq(node.given, nil)
-- Nothing is done when nothing is waited for, and a graph that is gone gets no answer.
node.next(10, said("more"))
local asks = node.asks
node.stop()
eq(node.asks, asks)
node.next(95, said("last"))
node.compacts()
node.close()
eq(node.asked.kind, "conversation.provider.cancel")
node.hear(node.asked)
eq(node.given, nil)
eq(texts(node.written_down.messages), "last")

-- The user asks for one between two turns. Nobody waits for it, except what is said meanwhile.
for _, policy in ipairs { THRESHOLDS, { kind = "Disabled" } } do
  for _, event in ipairs { "compacted", "failed" } do
    node = agent(policy)
    node.compact()
    eq(next(node.given), nil)
    eq(node.asked.kind, "conversation.provider.compact")
    node.compaction = node.asked.request_id
    node.given = nil
    node.event(event, FAILED)
    eq(node.given, nil)

    node.compact()
    node.compaction = node.asked.request_id
    node.messages(said("meanwhile"))
    eq(node.given, nil)
    node.event(event, FAILED)
    if policy == THRESHOLDS then node.prepared { kind = "Ready", regular_window = 100 } end
    eq(texts(node.given.Out.messages), "meanwhile")
  end
end
-- It can be stopped like a turn.
node.compact()
node.interrupt()
eq(node.asked.kind, "conversation.provider.cancel")
node.given = nil
node.hear(node.asked)
eq(node.given, nil)
node.messages(said("go on"))
eq(texts(node.given.Out.messages), "go on")

-- What the provider can't say ends the turn.
node = agent()
node.messages(said("hello"))
node.prepared { kind = "Error", error = { code = "compaction_unsupported", message = "p can't do it" } }
eq(node.given.Failed.code, "compaction_unsupported")

-- Another model from here on, also for the node behind this one.
local choice = { provider = "q", model = "large", provider_options = {}, reasoning_effort = { present = false, value = "" } }
node.options(choice)
eq(node.given.Options, choice)
node.next(95, said("hello"))
node.compacts()
eq(node.asked.provider, "q")
eq(node.asked.model, "large")

-- A graph can have the node when the settings turn compaction off.
node = agent({ kind = "Disabled" })
node.messages(said("hello"))
eq(texts(node.given.Out.messages), "hello")
eq(node.asks, 0)

-- Nobody can say how full a conversation is when its provider wasn't started. The node behind this
-- one ends the turn then.
node = agent()
choice.provider = "gone"
node.options(choice)
node.messages(said("hello"))
eq(texts(node.given.Out.messages), "hello")
eq(node.asks, 0)
