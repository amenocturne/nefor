-- The `model-prompt` node: one question to a fixed model, one answer as text. It is
-- what an agent becomes that has no tools and whose graph names the provider and the
-- model; every other text agent is a `model-turn` (model_turn.lua).
--
-- A graph can come back to it, for example to ask again. Then the question continues
-- the same conversation.
local approval = require("nefor.tool_approval")
local messages = require("nodes.turn.messages")
local nodes = require("nodes.node")
local turns = require("nodes.turn.phases")

local M = { name = "mag-model-prompt", kinds = { ["graph.node.model_prompt"] = true } }

-- `model_context` says how much a model reads (libs/model-context.lua).
function M.new(publish, model_context)
  local spec = { name = M.name, kinds = M.kinds }

  local function answer(firing, result)
    publish(nodes.done(firing, "nefor.agent.Result", result))
  end

  local function ask(node, firing)
    local params, input = firing.params, firing.input
    local selection = input.constructor == "Begin" and input.value.selection or params
    turns.open(node, firing, selection, { policy = approval.from_mag(params.tool_approval_policy), system = params.system })
    turns.ask(node, firing, selection, messages.of(firing, model_context))
  end

  local function start_next(node)
    while not node.turn and #node.queue > 0 do
      local waiting = table.remove(node.queue, 1)
      if waiting.interrupted then answer(waiting.firing, turns.failure("model-prompt interrupted"))
      else ask(node, waiting.firing) end
    end
  end

  function spec.fire(node, firing)
    node.queue[#node.queue + 1] = { firing = firing }
    start_next(node)
  end

  -- It was offered none.
  function spec.read_calls(turn, result)
    if #turn.streamed_calls > 0 or result.finish_reason == "tool_calls" or next(result.tool_calls or {}) then
      return nil, "model-prompt received unexpected tool calls"
    end
  end

  function spec.finished(node, turn)
    answer(turn.firing, turn.result)
    start_next(node)
  end

  function spec.interrupt(node)
    for _, waiting in ipairs(node.queue) do waiting.interrupted = true end
    turns.stop(node, "model-prompt interrupted")
  end
  spec.retire = spec.interrupt

  return turns.receiver(publish, spec)
end

return M
