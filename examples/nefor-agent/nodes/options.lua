-- An options node carries a generation choice (provider, model, effort) to
-- the llm nodes wired after it. Each firing answers with the same selection
-- as Changed; the llm node takes it for its conversation.
local M = { name = "mag-options" }

function M.new(publish)
  return function(body)
    if body.kind ~= "graph.node.options" then return end
    publish {
      kind = "graph.node.done", run_id = body.run_id, node_id = body.node_id, firing_id = body.firing_id,
      output = { wire = "nefor.options.Changed", value = body.input },
    }
  end
end

return M
