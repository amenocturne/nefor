-- An actor may answer several times. An arrival names one answer, in one
-- workflow. Its type and value are already in the session journal.
local graph = require("nefor.graph_protocol")
local result = require("nefor.mag_result_text")

local M = {}

local function outputs(visit, runs, receive)
  if not visit then return nil, "this config has no session reader for prior outputs" end
  return visit(graph.arrival.kind, runs, function(from, body)
    if from == "mag" and body.from ~= "mag.control" and runs[body.run_id] then receive(body) end
  end)
end

function M.list(visit, run_id)
  local list = nefor.json.mark_array({})
  local ok, reason = outputs(visit, { [run_id] = true }, function(body)
    list[#list + 1] = { arrival_id = body.arrival_id, from = body.from,
      wire = body.wire, type = result.type_name(body.semantic_type) }
  end)
  if not ok then return nil, reason end
  return list
end

-- Check every reference before any node can run, including those in a
-- traversal's template. Read the journal once and keep only selected values.
function M.bind(nodes, visit, check_run)
  local selected, references = {}, {}
  for _, node in ipairs(nodes) do
    if node.factory == "nefor.factory.prior" then
      local run, arrival = node.params.run_id, node.params.arrival_id
      if not selected[run] then
        local reason = check_run(run)
        if reason then return nil, "prior: " .. reason end
        selected[run] = {}
      end
      selected[run][arrival] = {}
      references[#references + 1] = node
    end
  end
  if #references == 0 then return selected end
  local ok, reason = outputs(visit, selected, function(body)
    local item = selected[body.run_id][body.arrival_id]
    if item then
      item.type_id, item.name = body.semantic_type_id, result.type_name(body.semantic_type)
      item.value = body.value.value
      -- A transform such as discard omits the Unit payload. The node
      -- protocol represents the same Unit with an explicit JSON null.
      if item.value == nil and body.semantic_type.kind == "primitive" and item.name == "Unit" then
        item.value = nefor.json.decode("null")
      end
    end
  end)
  if not ok then return nil, reason end
  for _, node in ipairs(references) do
    local run, arrival = node.params.run_id, node.params.arrival_id
    local item, port = selected[run][arrival], node.outputs[1]
    local label = ("prior %s in %s"):format(arrival, run)
    if item.value == nil then return nil, label .. " is not a recorded output" end
    if item.type_id ~= port.type_id then
      return nil, ("%s has type %s, expected %s (different type IDs)"):format(
        label, item.name, result.type_name(port.type))
    end
  end
  return selected
end

return M
