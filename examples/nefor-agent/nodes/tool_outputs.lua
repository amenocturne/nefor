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
local model_context = require("libs.model-context")

local M = {}

local FIELDS = { "output", "error", "output_path", "full_tool_output_path" }

function M.new()
  local runs = {} -- { lists = { the last of each node }, images = { the call of each one read } }
  local outputs = {}

  -- `replies` are the tools' answers to the calls of `handle`, in the same order.
  function outputs.keep(run_id, handle, replies)
    local run = runs[run_id] or { lists = {}, images = {} }
    runs[run_id] = run
    run.lists[handle.executor] = { firing_id = handle.firing_id, replies = replies }
    for i, result in ipairs(handle.results) do
      local output = replies[i].output
      if result.name == "read_image" and model_context.is_image_reference(output) then
        run.images[output.occurrence] = { capability_id = replies[i].id, tool_call_id = result.id }
      end
    end
  end

  -- Write what the tools returned into the lists in `value`. `found(image, path)` hears
  -- of every image with a known call.
  local function fill(run, value, path, found)
    if type(value) ~= "table" then return end
    local list = value.results and run.lists[value.executor]
    if list and list.firing_id == value.firing_id then
      for i, result in ipairs(value.results) do
        for _, field in ipairs(FIELDS) do result[field] = list.replies[i][field] end
      end
    end
    if found and model_context.is_image_reference(value) and run.images[value.occurrence] then
      return found(value, path)
    end
    local keys = {}
    for key in pairs(value) do keys[#keys + 1] = key end
    table.sort(keys)
    for _, key in ipairs(keys) do
      path[#path + 1] = key
      fill(run, value[key], path, found)
      path[#path] = nil
    end
  end

  -- The same value, as an agent reads its task.
  function outputs.of_task(run_id, value)
    if runs[run_id] then fill(runs[run_id], value, {}) end
    return value
  end

  -- See what the process says. The result of a workflow also names the call of every
  -- image in it, so that the image can be found again in the session's log
  -- (lua/libs/mag-run-result.lua).
  function outputs.complete(body)
    if body.kind ~= graph.run_result.kind then return end
    local run = runs[body.run_id]
    runs[body.run_id] = nil
    if not run or body.result == nil then return end
    local images = nefor.json.mark_array({})
    fill(run, body.result, {}, function(image, path)
      local call = run.images[image.occurrence]
      images[#images + 1] = { path = nefor.json.mark_array(table.move(path, 1, #path, 1, {})),
        occurrence = image.occurrence, capability_id = call.capability_id, tool_call_id = call.tool_call_id }
    end)
    if #images > 0 then body.image_references = images end
  end

  return outputs
end

return M
