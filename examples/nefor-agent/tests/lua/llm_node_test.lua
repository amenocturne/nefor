-- nodes/llm.lua of the example: what becomes of a request that doesn't simply get its answer.
local conversation = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")

-- A node that was just given a prompt, and what it has said since.
local function asked(model, principal)
  local node = { said = {} }
  node.hears = require("nodes.llm").new(function(message) node.said[#node.said + 1] = message end, {
    system_prompt = function(config) return config.system end,
    has_provider = function(name) return name == "p" end,
  })
  node.hears { kind = "graph.node.llm", run_id = "run", node_id = "reader.llm", firing_id = "f",
    params = { model = { constructor = "Profile", value = "current" }, tools = {}, system = "Be brief.",
      role = { constructor = "None" }, tool_approval_policy = { constructor = "Default" } },
    input = { constructor = "Messages", value = { turn = "t", messages = { { role = "user", content = "Go." } } } },
    context = { session_id = "session", scope = "scope", principal = principal, model_snapshot = { profiles = { current = model } } } }
  function node.last() return node.said[#node.said] end
  return node
end

-- An answer broke off, and the user stops the turn before the model says anything again. They have
-- read what there was of it, so that stays in the conversation.
do
  local node = asked({ provider = "p", model = "m" }, "lead")
  local request_id = node.last().request_id
  for _, event in ipairs { { event = "text_delta", text = "The first " }, { event = "text_delta", text = "ha" }, { event = "retry" } } do
    event.request_id = request_id
    node.hears(provider.event(event))
  end
  node.hears(conversation.turn_stopped { turn = "t" })
  assert(node.last().kind == provider.cancel.kind and node.last().partial.content == "The first ha")
end

-- The provider wasn't started, so nobody would answer. The prompt stays in the conversation, and
-- the turn fails with the reason.
for _, principal in ipairs { "lead", "subagent" } do
  local node = asked({ provider = "gone", model = "m" }, principal)
  local added, done = node.said[#node.said - 1], node.last()
  assert(added.kind == conversation.added.kind and added.messages[1].content == "Go.")
  assert(done.outputs[1].wire == "nefor.llm.Failed")
  local why = done.outputs[1].value.message
  assert(why:find('The provider "gone" isn\'t started here', 1, true), why)
  -- An agent has the model that its workflow says.
  assert((why:find("/model", 1, true) ~= nil) == (principal == "lead"), why)
end
