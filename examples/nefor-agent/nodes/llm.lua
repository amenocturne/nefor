-- The `llm` node: messages in, one reply out.
--
--   Messages ──> the provider is asked ──> it answers ─┬─> ToolCalls
--   Options                                            ├─> Final
--                                                      └─> Failed, Cancelled
--
-- The node doesn't know a person's words from the results of tools: what arrives is what is
-- new in its conversation. The conversation is kept by whoever needs it, from the same
-- messages (lua/libs/conversation-history.lua). A node that a graph comes back to is the same
-- node, so it goes on with the same conversation.
local conversation = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")
local uuid = require("core.envelope").uuid_lite

-- For a model that was stopped before it said anything. Some services refuse an answer
-- without any text.
local STOPPED = "[interrupted by user]"
local NOTHING = nefor.json.decode("null")

-- Which model to ask. A graph names one of the config's profiles
-- (runtime/model_snapshot.lua), or writes the model down.
local function chosen_model(node)
  local model = node.config.model
  if model.constructor == "Profile" then
    local found = node.context.model_snapshot.profiles[model.value]
    return found, not found and ("there is no model profile %q"):format(model.value) or nil
  end
  local effort = model.value.reasoning_effort
  return { provider = model.value.provider, model = model.value.model,
    reasoning_effort = effort.constructor == "Some" and effort.value or nil }
end

-- What the provider says about the request, by its `event`. The others, such as how many
-- tokens it took, are for the chat.
local on_event = {}

function on_event.text_delta(node, event) node.state.said = node.state.said .. event.text end

-- The provider starts over, and what it had said doesn't count.
function on_event.retry(node) node.state.said = "" end

function on_event.completed(node, event)
  node.state.request_id = nil
  local calls, asked = event.message.tool_calls, node.state.asked
  if #calls > 0 then
    return { ToolCalls = { conversation_id = node.id, provider = asked.provider, model = asked.model, calls = calls } }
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
on_event.error = on_event.failed

-- What the model has said so far becomes its answer, so no question stays without one.
local function take_back(node)
  local said = node.state.said ~= "" and node.state.said or STOPPED
  return provider.cancel { request_id = node.state.request_id, conversation_id = node.id,
    partial = { role = "assistant", content = said } }
end

return require("nodes.ports") {
  name = "llm",
  outputs = { "ToolCalls", "Final", "Failed", "Cancelled" },

  open = function(node)
    local system, no_model, no_system
    node.state.model, no_model = chosen_model(node)
    system, no_system = node.services.system_prompt(node.config, node.run_id, node.node_id)
    node.state.problem = no_model or no_system
    if system then return { conversation.opened { conversation_id = node.id, system = system } } end
  end,

  input = {
    Messages = function(node, messages)
      if node.state.problem then return { fail = node.state.problem } end
      local model = node.state.model
      node.state.asked, node.state.request_id, node.state.said = model, uuid(), ""
      return { ask = { provider.generate {
        request_id = node.state.request_id, conversation_id = node.id, messages = messages,
        provider = model.provider, model = model.model,
        reasoning_effort = model.reasoning_effort, provider_options = model.provider_options,
        tools = node.config.tools, approval_policy = node.config.tool_approval_policy.constructor,
        invocation = { run_id = node.run_id, actor_id = node.node_id },
      } } }
    end,

    -- The next request goes to this model.
    Options = function(node, chosen)
      local effort = chosen.reasoning_effort
      node.state.model = { provider = chosen.provider, model = chosen.model,
        reasoning_effort = effort.present and effort.value or nil, provider_options = chosen.provider_options }
    end,
  },

  hears = {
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

  cancel = function(node)
    if node.state.request_id then return { take_back(node) } end
  end,

  close = function(node)
    local messages = {}
    if node.state.request_id then messages[1] = take_back(node) end
    messages[#messages + 1] = conversation.closed { conversation_id = node.id }
    return messages
  end,
}
