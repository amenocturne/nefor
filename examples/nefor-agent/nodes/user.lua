-- The `user` node of the lead's graph: what the user of nefor says and asks for, as values of
-- the graph. This file is about what waits, and when it goes on. Which model the user has chosen
-- is in model_choice.lua.
--
--   Listen ─────────────────────┐            ┌─> Nudge              what the user said
--   Final, Failed, Cancelled ───┼─> user ────┼─> Options, Compact   another model, a compaction
--     (the lead's turn is over) │            └─> Fatal              the lead can't go on
--             ^                 │
--             └── Listen <──────┘
--
-- The user talks on the bus and not in the graph, so this node always has an open firing: the
-- graph asks it to Listen, it answers when the user has said something, and is asked again.
--
-- While the lead has a turn, what the user says waits here, all of it together, and goes on
-- when the turn has ended. So do another model and a compaction, which come before that: the
-- next turn has them already. With Esc the prompts don't wait any longer, and the lead reads
-- them in its turn (nudges.lua).
--
-- Whether a turn runs, the nudges node says on the bus, since the end of a workflow can begin
-- one too.
local chat = require("nefor.chat_protocol")
local conversation = require("nefor.conversation_protocol")
local graph = require("nefor.graph_protocol")
local model_choice = require("nodes.model_choice")
local session = require("nefor.session_protocol")

local NOTHING = nefor.json.decode("null")

-- With one of these the conversation can't be read any more, now or later.
local FATAL = { provider_history_unavailable = true }

-- === What the user wants ===
--
-- What a message changes in the state, by its kind. A prompt can come before the graph runs,
-- and nothing of what an earlier nefor was asked still waits.
local wants = {}

wants[session.session_start.kind] = function(state)
  state.prompts, state.hurry = {}, false
  state.compaction = false
  model_choice.forget(state)
end

wants[chat.submitted.kind] = function(state, prompt)
  if prompt.text ~= "" then table.insert(state.prompts, { text = prompt.text, id = prompt.submission_id }) end
end

-- The turn that runs should read what waits, and this too, if it has a text.
wants[chat.nudged.kind] = function(state, nudge)
  if nudge.text then table.insert(state.prompts, { text = nudge.text }) end
  state.hurry = true
end

local function forget_prompts(state) state.prompts, state.hurry = {}, false end
wants[chat.cancel_requested.kind] = forget_prompts
wants[chat.interrupt_all.kind] = forget_prompts

wants[chat.compaction_requested.kind] = function(state) state.compaction = true end

-- === What can go on ===

local function is_idle(state) return state.turns == 0 and not state.begins end

-- What was said one after the other is one message for the model.
local function all_prompts(prompts)
  local texts, ids = {}, nefor.json.mark_array({})
  for i, prompt in ipairs(prompts) do
    texts[i] = prompt.text
    ids[#ids + 1] = prompt.id
  end
  return { text = table.concat(texts, "\n"), submission_ids = ids }
end

-- Everything that doesn't have to wait, or nothing.
local function what_goes_on(node)
  local state, given = node.state, {}
  local idle = is_idle(state)
  if idle and state.choice then
    local heard
    given.Options, heard = model_choice.take(node)
    given.say = { heard }
  end
  if idle and state.compaction then given.Compact, state.compaction = NOTHING, false end
  if #state.prompts > 0 and (idle or state.hurry) then
    given.Nudge, state.prompts = all_prompts(state.prompts), {}
    state.begins = idle
  end
  state.hurry = false
  return next(given) and given
end

-- One answer to Listen, and the graph asks again.
local function answer(node)
  local given = what_goes_on(node)
  if given then given.Listen = NOTHING end
  return given
end

local function turn_is_over(node)
  node.state.turns = node.state.turns - 1
  return what_goes_on(node)
end

local definition = {
  name = "user",
  outputs = { "Options", "Compact", "Nudge", "Fatal", "Listen" },
  remembers = {},
  hears = {},

  open = function(node, memory)
    node.state = memory
    memory.conversation_id = node.id_of(node.config.llm)
    memory.turns = 0        -- how many run: their beginnings that were heard, without their ends
    memory.begins = false   -- the prompts of the next one are on their way
    model_choice.open(node, memory.conversation_id)
  end,

  input = {
    Listen = function(node) return answer(node) or { ask = {} } end,
    Final = turn_is_over,
    Cancelled = turn_is_over,
    Failed = function(node, reason)
      if FATAL[reason.code] then return { Fatal = reason } end
      return turn_is_over(node)
    end,
  },

  close = function() end,
}

for kind, learn in pairs(model_choice.learns) do wants[kind] = learn end
for kind, learn in pairs(wants) do
  definition.remembers[kind] = learn
  definition.hears[kind] = function(node, message)
    learn(node.state, message)
    -- Between an answer and the next Listen nobody waits. That Listen gets it.
    if #node.waiting > 0 then return answer(node) end
  end
end

definition.hears[conversation.turn_started.kind] = function(node, started)
  if started.conversation_id ~= node.state.conversation_id then return end
  node.state.turns, node.state.begins = node.state.turns + 1, false
end

-- Every node of the lead ends what it does now. The turn ends in the usual way, as Cancelled.
local function stop(node)
  forget_prompts(node.state)
  return { ask = { graph.interrupt_run { run_id = node.run_id } } }
end
definition.hears[chat.cancel_requested.kind], definition.hears[chat.interrupt_all.kind] = stop, stop

return require("nodes.ports")(definition)
