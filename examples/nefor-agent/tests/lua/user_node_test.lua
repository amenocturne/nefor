-- nodes/user.lua of the example: when the lead hears what the user said and asked for.
local user = require("nodes.user")

local LEAD = "session/lead/lead.llm"
local UNIT = nefor.json.decode("null")

local function eq(actual, expected)
  if actual ~= expected then error(("expected %s, got %s"):format(tostring(expected), tostring(actual)), 2) end
end

-- A lead's graph around the node, that has just been opened. `before` are messages of that time:
-- `saved` ones of the session, and what the user did before the graph ran. What the node
-- gives goes into `given` one after the other, as "Nudge hello", and `node.said` is what it
-- last said on the bus, after `node.said_before`.
local function open(before)
  before = before or {}
  local node, given, firings = { config = {} }, {}, 0
  local receive, remember = user.new(function(message)
    if message.kind ~= "graph.node.done" then
      node.said_before, node.said = node.said, message
      return
    end
    assert(not message.error, message.error)
    for _, output in ipairs(message.outputs) do
      local name, value = output.wire:match("[^.]+$"), output.value
      if name == "Listen" then node.listens = "again"
      elseif name == "Nudge" then given[#given + 1] = "Nudge " .. value.text:gsub("\n", "+")
        node.submission_ids = value.submission_ids
      elseif name == "Options" then
        given[#given + 1] = ("Options %s/%s/%s"):format(value.provider, value.model,
          value.reasoning_effort.present and value.reasoning_effort.value or "-")
      elseif name == "Fatal" then given[#given + 1] = "Fatal " .. value.code
      else given[#given + 1] = name end
    end
  end, {
    model_settings = function(model)
      if model.model == "broken" then return nil, "no such settings" end
      return { provider = model.provider, model = model.model, provider_options = {} }
    end,
    chosen_at_start = before.chosen or {},
  })

  local function fire(port, value)
    firings = firings + 1
    receive { kind = "graph.node.user", run_id = "lead", node_id = "user", firing_id = "f" .. firings,
      params = { llm = "lead.llm" }, input = { constructor = port, value = value },
      context = { session_id = "session", model_snapshot = { profiles = {
        current = { provider = "p", model = "configured", reasoning_effort = "low" } } } } }
  end

  function node.hear(message) receive(message) end
  function node.says(text) receive { kind = "chat.input.submit", text = text, submission_id = "s-" .. text } end
  function node.turn_starts() receive { kind = "conversation.turn_started", conversation_id = LEAD, turn = "t" } end
  function node.turn_ends(how, reason) fire(how or "Final", reason or UNIT) end
  -- The graph asks again. Not at once, as in the real one.
  function node.asks_again()
    if node.listens ~= "again" then return end
    node.listens = "yes"
    fire("Listen", UNIT)
  end
  -- What came of everything since the last time.
  function node.gives()
    node.asks_again()
    node.asks_again()
    local all = table.concat(given, ", ")
    given = {}
    return all
  end

  for _, message in ipairs(before.saved or {}) do remember(message) end
  receive { kind = "sessions.session_start" }
  for _, message in ipairs(before.early or {}) do receive(message) end
  node.listens = "again"
  return node
end

local function asks_for(provider, model) return { kind = "chat.model.set", provider = provider, model = model } end
local function accepts(provider, model) return { kind = "chat.model.set_ack", provider = provider, model = model } end
local function effort(provider, name) return { kind = "chat.reasoning.set", provider = provider, effort = name } end

-- === Prompts ===

-- Between two turns one goes on at once. During a turn they wait, and go on together.
local node = open()
eq(node.gives(), "Options p/configured/low")
node.says("one")
node.says("two") -- before the turn has begun
eq(node.gives(), "Nudge one")
eq(node.submission_ids[1], "s-one")
node.turn_starts()
node.says("three")
eq(node.gives(), "")
node.turn_ends()
eq(node.gives(), "Nudge two+three")
eq(table.concat(node.submission_ids, " "), "s-two s-three")
node.turn_starts()

-- With Esc they go into the turn, also with a text of its own.
node.says("four")
node.hear { kind = "chat.steer" }
eq(node.gives(), "Nudge four")
node.hear { kind = "chat.steer", text = "five" }
eq(node.gives(), "Nudge five")
node.says("six")
node.turn_ends("Failed", { code = "no_luck", message = "the service is away" })
eq(node.gives(), "Nudge six")
node.turn_starts()

-- A stop is for the graph, and what waited is the user's again.
node.says("seven")
node.hear { kind = "chat.interrupt" }
eq(node.said.kind, "mag.interrupt_run")
eq(node.said.run_id, "lead")
node.turn_ends("Cancelled")
eq(node.gives(), "")

-- The end of a workflow has begun a turn. The end of the one before can be heard after that.
node.turn_starts()
node.turn_starts()
node.turn_ends()
node.says("eight")
eq(node.gives(), "")
node.turn_ends()
eq(node.gives(), "Nudge eight")
node.turn_starts()
node.turn_ends("Failed", { code = "provider_history_unavailable", message = "a picture is missing" })
eq(node.gives(), "Fatal provider_history_unavailable")

-- === Another model, and a compaction ===

node = open()
node.gives()
eq(node.said.kind .. " " .. node.said.model, "lead.model_in_use configured")
node.hear(asks_for("p", "large"))
eq(node.gives(), "")
node.hear(accepts("p", "small")) -- somebody else's
node.hear(accepts("p", "large"))
eq(node.gives(), "Options p/large/low")
eq(node.said.model, "large")
node.hear { kind = "chat.compaction.request" }
eq(node.gives(), "Compact")

-- During a turn they wait, in front of the prompts, and only the last model counts.
node.says("one")
node.gives()
node.turn_starts()
node.hear(effort("p", "high"))
node.hear(asks_for("p", "largest"))
node.hear(accepts("p", "largest"))
node.hear { kind = "chat.compaction.request" }
node.hear { kind = "chat.compaction.request" }
node.says("two")
eq(node.gives(), "")
node.hear { kind = "chat.steer" }
eq(node.gives(), "Nudge two")
node.says("three")
node.turn_ends()
eq(node.gives(), "Options p/largest/high, Compact, Nudge three")
eq(node.said.model, "largest")
node.turn_starts()

-- An effort belongs to its provider, and one that a turn is stopped for counts too.
node.hear(asks_for("q", "other"))
node.hear(accepts("q", "other"))
node.hear(effort("p", "medium"))
node.hear { kind = "chat.interrupt" }
node.turn_ends("Cancelled")
eq(node.gives(), "Options q/other/-")
node.hear(asks_for("q", "broken"))
node.hear(accepts("q", "broken"))
eq(node.gives(), "")
eq(node.said_before.title, "Model unavailable")
eq(node.said.kind .. " " .. node.said.model, "lead.model_in_use other")

-- === Before the graph runs ===

local function asked(provider, model, name)
  return { kind = "conversation.provider.invoke", conversation_id = LEAD, provider = provider, model = model,
    reasoning_effort = name, messages = {} }
end
local SAVED = { { kind = "sessions.session_start" },
  { kind = "chat.input.submit", text = "never read" }, asked("p", "early", "low"), asked("p", "late", "high") }

node = open { saved = SAVED, early = { { kind = "chat.input.submit", text = "hello", submission_id = "s" } } }
eq(node.gives(), "Options p/late/high, Nudge hello")
eq(open({ saved = SAVED, chosen = { provider = "p", model = "asked-for" } }).gives(), "Options p/asked-for/high")
eq(open({ saved = SAVED, chosen = { provider = "q", model = "asked-for" } }).gives(), "Options q/asked-for/low")
eq(open({ saved = SAVED, chosen = { reasoning_effort = "none" } }).gives(), "Options p/late/none")
