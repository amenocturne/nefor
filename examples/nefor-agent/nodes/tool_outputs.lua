-- What the tools returned, for readers that aren't the model which called them.
--
-- A graph carries a list of results, each naming its reply by id, because the model has
-- the replies already (turn/tool_replies.lua). But the same list can be an agent's task
-- (adapter.lua) or the result of a workflow (mag_process.lua). Whoever reads it there
-- hasn't followed the calls, so there every result carries what its tool returned.
--
-- Only the last list of each node is kept, until its run ends: a list becomes a task or a
-- result as soon as it is there.
local graph = require("nefor.graph_protocol")

local M = {}

local FIELDS = { "output", "error", "output_path", "full_tool_output_path" }

function M.new()
  local runs = {} -- by its id, the last list of each node: { [node] = { firing_id, replies } }
  local outputs = {}

  -- `replies` are the tools' answers to the calls of `handle`, in the same order.
  function outputs.keep(run_id, handle, replies)
    runs[run_id] = runs[run_id] or {}
    runs[run_id][handle.executor] = { firing_id = handle.firing_id, replies = replies }
  end

  -- Write what the tools returned into the lists in `value`.
  local function fill(lists, value)
    if type(value) ~= "table" then return end
    local list = value.results and lists[value.executor]
    if list and list.firing_id == value.firing_id then
      for i, result in ipairs(value.results) do
        for _, field in ipairs(FIELDS) do result[field] = list.replies[i][field] end
      end
    end
    for _, part in pairs(value) do fill(lists, part) end
  end

  -- The same value, as an agent reads its task.
  function outputs.of_task(run_id, value)
    if runs[run_id] then fill(runs[run_id], value) end
    return value
  end

  -- See what the process says.
  function outputs.complete(body)
    if body.kind ~= graph.run_result.kind then return end
    local lists = runs[body.run_id]
    runs[body.run_id] = nil
    if lists then fill(lists, body.result) end
  end

  return outputs
end

return M
