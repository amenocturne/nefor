-- The `compact` node of an agent. It stands before the `llm` node and keeps the conversation
-- within what the model can read.
--
--   Messages ──> how full is it? ─┬─> not very ──────────────────────────┬─> Out
--                                 ├─> soon full ────> the model is told ─┤
--                                 └─> full, or the ─> it is compacted ───┘
--                                     model asks
--
-- To compact a conversation is to put something shorter in the place of its older part, a
-- checkpoint. Only the provider can make one, and only it knows how much is in use. Whoever
-- has a copy of the conversation reads the checkpoint on the bus
-- (lua/libs/conversation-history/init.lua), so nothing of it comes through here.
--
-- What counts as full is `compaction_policy` of config/settings.lua. From `soft_percent` on
-- the model is told, again after every `step_percent`, and can ask for a compaction with the
-- tool `self_compact`. At `hard_percent` it happens before the next request. If that fails,
-- or the next answer is just as full, the turn ends with an error: the request would fail.
--
-- The user can also ask for it between two turns, whatever the policy says (`Compact`). What
-- arrives meanwhile waits until the compaction has ended.
local conversation = require("nefor.conversation_protocol")
local policy = require("nefor.compaction_policy")
local provider = require("nefor.provider_protocol")
local chosen_model = require("nodes.chosen_model")
local uuid = require("core.envelope").uuid_lite

local NOTICE = "Context usage is %g%% of the regular %g-token window (%g tokens). You may now request self_compact({}) to compact this context. Automatic compaction runs before another model request at %g%%."

-- What the model reads as the result of its own `self_compact`.
local COMPACTED = "The conversation was compacted: a shorter version stands for everything before this call."
local NOT_NEEDED = "The conversation was not compacted, because it isn't needed yet. It is possible once %g%% of the context is in use."
local NOT_COMPACTED = "[tool error] The conversation was not compacted: %s"

local function answer_calls(node, text)
  for _, result in ipairs(node.state.own_calls) do result.content = text end
  node.state.own_calls = {}
end

-- Messages are held until the conversation has room for them. The bus shares a message
-- between all who read it, so one that gets another content here is a copy.
local function hold(node, messages)
  for _, message in ipairs(messages) do
    if message.role == "tool" and message.tool_name == "self_compact" then
      message = { role = "tool", tool_call_id = message.tool_call_id, tool_name = message.tool_name }
      table.insert(node.state.own_calls, message)
    end
    table.insert(node.state.held, message)
  end
end

-- === How it goes on ===

local function is_stopped(node) return node.is_stopped(node.state.turn) end

local function pass_on(node)
  local messages = nefor.json.mark_array(node.state.held)
  node.state.held = {}
  return { Out = { turn = node.state.turn, messages = messages } }
end

-- The llm node writes them down and ends the turn.
local function pass_on_stopped(node)
  answer_calls(node, NOT_COMPACTED:format("the turn was stopped"))
  return pass_on(node)
end

-- Write down what doesn't go on: every tool call needs its result.
local function write_down(node)
  local messages = nefor.json.mark_array(node.state.held)
  node.state.held = {}
  if #messages == 0 then return end
  return { conversation.added { conversation_id = node.state.conversation_id, messages = messages } }
end

-- The turn ends here.
local function fail(node, reason)
  if is_stopped(node) then return pass_on_stopped(node) end
  answer_calls(node, NOT_COMPACTED:format(reason.message))
  return { say = write_down(node), Failed = { code = reason.code, message = reason.message } }
end

-- === What it asks ===

local function request(node, message, more)
  local model = node.state.model
  node.state.request_id = uuid()
  local body = { request_id = node.state.request_id, conversation_id = node.state.conversation_id,
    provider = model.provider, model = model.model, provider_options = model.provider_options }
  for name, value in pairs(more) do body[name] = value end
  return message(body)
end

local function how_full(node)
  local policy_is_off = node.services.compaction_policy.kind == "Disabled"
  -- Without a provider the llm node ends the turn.
  if policy_is_off or not node.services.has_provider(node.state.model.provider) then return pass_on(node) end
  return { ask = { request(node, conversation.compaction_prepare_request,
    { policy = node.services.compaction_policy }) } }
end

local function compaction(node)
  return request(node, provider.compact, { invocation = { run_id = node.run_id, actor_id = node.node_id } })
end

local function give_up(node)
  return provider.cancel { request_id = node.state.request_id, conversation_id = node.state.conversation_id }
end

-- === What it decides ===

local function tell_the_model(node, percent, tokens, window)
  local limits = node.services.compaction_policy
  local milestone = policy.milestone(limits, percent)
  if milestone <= node.state.told_at then return end
  node.state.told_at = milestone
  table.insert(node.state.held, { role = "system", until_compacted = true,
    content = NOTICE:format(percent, window, tokens, limits.hard_percent) })
end

-- `ready.used` is how many tokens the conversation had with the last answer. Nobody knows it
-- before the first answer, and after a compaction before the next one.
local function decide(node, ready)
  local limits, window = node.services.compaction_policy, ready.regular_window
  local percent = ready.used and 100 * ready.used / window or 0
  local just_compacted = node.state.just_compacted
  if ready.used then node.state.just_compacted = false end
  node.state.is_full = percent >= limits.hard_percent
  if node.state.is_full and just_compacted then
    return fail(node, { code = "compaction_no_progress",
      message = ("The conversation was compacted and is %.0f%% full again after one answer."):format(percent) })
  end
  local wanted = #node.state.own_calls > 0
  if node.state.is_full or wanted and percent >= limits.soft_percent then return { ask = { compaction(node) } } end
  if wanted then answer_calls(node, NOT_NEEDED:format(limits.soft_percent)) end
  if percent >= limits.soft_percent then tell_the_model(node, percent, ready.used, window) end
  return pass_on(node)
end

-- What became of the compaction, by the `event` of the provider.
local on_event = {}

-- The compaction that the user asked for is over, whatever came of it.
local function user_can_go_on(node)
  node.state.by_user = false
  if #node.state.held > 0 then return how_full(node) end
end

function on_event.compacted(node)
  node.state.told_at, node.state.just_compacted = 0, true
  if node.state.by_user then return user_can_go_on(node) end
  answer_calls(node, COMPACTED)
  return pass_on(node)
end

function on_event.failed(node, event)
  if node.state.by_user then return user_can_go_on(node) end
  if node.state.is_full then return fail(node, event.error) end
  answer_calls(node, NOT_COMPACTED:format(event.error.message))
  return pass_on(node)
end

return require("nodes.ports") {
  name = "compact",
  outputs = { "Out", "Options", "Failed" },

  open = function(node)
    node.state = {
      conversation_id = node.id_of(node.config.llm),
      turn = nil,             -- the turn that the last messages belong to
      held = {},              -- the messages that wait
      own_calls = {},         -- the results of `self_compact` among them
      request_id = nil,       -- what it waits for, …
      by_user = false,        -- … and whether that is a compaction that the user asked for
      is_full = false,        -- the next request has to wait for a compaction
      told_at = 0,            -- the percentage at which the model was last told
      just_compacted = false, -- there was no answer since the last compaction
    }
    node.state.model, node.state.problem = chosen_model.first(node)
  end,

  input = {
    Messages = function(node, round)
      if node.state.problem then return { fail = node.state.problem } end
      node.state.turn = round.turn
      hold(node, round.messages)
      if is_stopped(node) then return pass_on_stopped(node) end
      if node.state.by_user then return { ask = {} } end
      return how_full(node)
    end,

    Compact = function(node)
      if node.state.problem then return { fail = node.state.problem } end
      node.state.by_user = true
      return { say = { compaction(node) } }
    end,

    Options = function(node, options)
      node.state.model = chosen_model.next(options)
      return { Options = options }
    end,
  },

  hears = {
    -- An answer that is on the bus before the cancel counts, and the turn ends all the same.
    [conversation.turn_stopped.kind] = function(node, stop)
      if node.state.request_id and node.state.turn == stop.turn then return { ask = { give_up(node) } } end
    end,

    [conversation.compaction_prepared.kind] = function(node, prepared)
      if prepared.request_id ~= node.state.request_id then return end
      node.state.request_id = nil
      if prepared.outcome.kind == "Error" then return fail(node, prepared.outcome.error) end
      if is_stopped(node) then return pass_on_stopped(node) end
      return decide(node, prepared.outcome)
    end,

    [provider.event.kind] = function(node, event)
      local on = event.request_id == node.state.request_id and on_event[event.event]
      if not on then return end
      node.state.request_id = nil
      return on(node, event)
    end,

    -- The node's own cancel. It doesn't wait for the provider.
    [provider.cancel.kind] = function(node, cancelled)
      if cancelled.request_id ~= node.state.request_id then return end
      node.state.request_id, node.state.by_user = nil, false
      if #node.state.held > 0 then return pass_on_stopped(node) end
    end,
  },

  -- No turn runs, so nobody stops one.
  cancel = function(node)
    if node.state.by_user and #node.state.held == 0 then return { give_up(node) } end
  end,

  close = function(node)
    local last_words = write_down(node) or {}
    if node.state.request_id then table.insert(last_words, 1, give_up(node)) end
    return last_words
  end,
}
