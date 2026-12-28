-- The `llm` node: messages in, one reply out.
--
--   Messages ──> the provider is asked ──> it answers ─┬─> ToolCalls
--   Options                                            ├─> Final
--                                                      └─> Failed, Cancelled
--
-- The node doesn't know the user's words from the results of tools: what arrives is what is
-- new in its conversation. The conversation is kept by whoever needs it, from the same
-- messages (lua/libs/conversation-history/init.lua). A node that a graph comes back to is the same
-- node, so it goes on with the same conversation.
local answer_so_far = require("nefor.answer_so_far")
local conversation = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")
local chosen_model = require("nodes.chosen_model")
local uuid = require("core.envelope").uuid_lite

-- For a model that was stopped before it said anything. Some services refuse an answer
-- without any text.
local function stopped_answer(said)
  return { role = "assistant", content = said ~= "" and said or "[interrupted by user]" }
end

local NOTHING = nefor.json.decode("null")

-- What the provider says about the request, by its `event`. The others, such as how many
-- tokens it took, are for the chat.
local on_event = {}

function on_event.text_delta(node, event) answer_so_far.says(node.state.said, event.text) end

function on_event.retry(node) answer_so_far.breaks_off(node.state.said) end

function on_event.completed(node, event)
  node.state.request_id = nil
  local calls, asked = event.message.tool_calls, node.state.asked
  if #calls > 0 then
    return { ToolCalls = { turn = node.state.turn, conversation_id = node.id,
      provider = asked.provider, model = asked.model, calls = calls } }
  end
  return { Final = event.message.content }
end

function on_event.failed(node, event)
  node.state.request_id = nil
  local reason = event.error or {}
  return { Failed = {
    code = reason.code or event.code or "provider_failed",
    message = event.message or reason.message or "The provider gave no answer",
  } }
end

-- What the model has said so far becomes its answer, so no question stays without one.
local function take_back(node)
  return provider.cancel { request_id = node.state.request_id, conversation_id = node.id,
    partial = stopped_answer(answer_so_far.text(node.state.said)) }
end

-- The turn was stopped while these messages were on their way here. They belong to the
-- conversation all the same.
local function only_write_down(node, messages)
  local added = nefor.json.mark_array({ table.unpack(messages) })
  table.insert(added, stopped_answer(""))
  return { say = { conversation.added { conversation_id = node.id, messages = added } }, Cancelled = NOTHING }
end

-- Nobody would ever answer a request to such a provider. So the turn fails at once, and what was
-- said stays in the conversation for the next one.
local function has_no_provider(node, messages)
  local problem = ('The provider "%s" isn\'t started here, so its model can\'t answer.'):format(node.state.model.provider)
  if node.context.principal == "lead" then problem = problem .. " Choose another one with /model." end
  return { say = { conversation.added { conversation_id = node.id, messages = messages } },
    Failed = { code = "provider_not_started", message = problem } }
end

return require("nodes.ports") {
  name = "llm",
  outputs = { "ToolCalls", "Final", "Failed", "Cancelled" },

  -- The lead's conversation goes on when the session is opened again.
  remembers = {
    [conversation.opened.kind] = function(memory, opened) memory[opened.conversation_id] = true end,
  },

  open = function(node, memory)
    node.state = {
      model = nil,      -- the one that is asked next, …
      asked = nil,      -- … and the one that was asked last
      turn = nil,       -- for which turn that was
      request_id = nil, -- while the provider works on it, …
      said = nil,       -- … what it has said of the answer (nefor.answer_so_far)
      problem = nil,    -- why the node can't ask any model
    }
    local system, no_model, no_system
    node.state.model, no_model = chosen_model.first(node)
    system, no_system = node.services.system_prompt(node.config, node.run_id, node.node_id)
    node.state.problem = no_model or no_system
    if system and not memory[node.id] then
      return { conversation.opened { conversation_id = node.id, run_id = node.run_id,
        principal = node.context.principal, system = system } }
    end
  end,

  input = {
    Messages = function(node, round)
      if node.state.problem then return { fail = node.state.problem } end
      if node.is_stopped(round.turn) then return only_write_down(node, round.messages) end
      local model = node.state.model
      if not node.services.has_provider(model.provider) then return has_no_provider(node, round.messages) end
      node.state.asked, node.state.turn = model, round.turn
      node.state.request_id, node.state.said = uuid(), answer_so_far.new()
      return { ask = { provider.generate {
        request_id = node.state.request_id, conversation_id = node.id, messages = round.messages,
        provider = model.provider, model = model.model,
        reasoning_effort = model.reasoning_effort, provider_options = model.provider_options,
        tools = node.config.tools, approval_policy = node.config.tool_approval_policy.constructor,
        invocation = { run_id = node.run_id, actor_id = node.node_id },
      } } }
    end,

    -- The next request goes to this model.
    Options = function(node, options) node.state.model = chosen_model.next(options) end,
  },

  hears = {
    [conversation.turn_stopped.kind] = function(node, stop)
      if node.state.request_id and node.state.turn == stop.turn then return { ask = { take_back(node) } } end
    end,

    [provider.event.kind] = function(node, event)
      local on = event.request_id == node.state.request_id and on_event[event.event]
      if on then return on(node, event) end
    end,

    -- The node's own cancel. It doesn't wait for the provider.
    [provider.cancel.kind] = function(node, cancelled)
      if cancelled.request_id ~= node.state.request_id then return end
      node.state.request_id = nil
      return { Cancelled = NOTHING }
    end,
  },

  close = function(node)
    if node.state.request_id then return { take_back(node) } end
  end,
}
