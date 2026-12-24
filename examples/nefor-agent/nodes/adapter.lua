-- The `adapter` node: an agent's task as a message for its model.
--
--   Prompt   text that is ready for a model
--   Task     a value, which the model reads together with its type
local model_context = require("libs.model-context")
local node = require("nodes.node")
local M = { name = "mag-adapter", kinds = { ["graph.node.adapter"] = true } }

local function content(input, schema)
  if input.constructor == "Prompt" then return input.value.content end
  return model_context.project({ { value = { value = input.value, mag_type = schema } } }, true)[1]
end

-- `outputs` is described in tool_outputs.lua.
function M.new(publish, outputs)
  return function(body)
    if not M.kinds[body.kind] then return end
    local task = outputs.of_task(body.run_id, body.input)
    local message = { role = "user", content = content(task, body.params.schema) }
    publish(node.done(body, "nefor.turn.Projection", { messages = nefor.json.mark_array { message } }))
  end
end

return M
