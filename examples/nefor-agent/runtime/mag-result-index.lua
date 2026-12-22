-- A tool handle names its results by the id of their tool.result. Each model
-- actor keeps the replies of its runs until a handle that names them arrives,
-- even when the graph sends the handle through an inbox first. A model's
-- finished turn waits for none, such as the late reply of an interrupted call.
local M = {}

function M.new()
  local calls = {} -- by id, from the invocation on
  local index = {}

  local function drop(field, value)
    for id, call in pairs(calls) do
      if call[field] == value then calls[id] = nil end
    end
  end

  function index.turn_ended(conversation)
    drop("conversation", conversation)
  end

  function index.observe(body, models)
    local invocation = body.invocation
    if body.kind == "tool.result" then
      local call = calls[body.id]
      if call then call.reply = body end
    elseif invocation and body.id == invocation.capability_id and models[invocation.run_id] then
      calls[body.id] = { run_id = invocation.run_id, conversation = invocation.conversation_id }
    elseif body.kind == "mag.run_complete" or body.kind == "mag.run_failed" then
      drop("run_id", body.run_id)
    end
  end

  function index.take(handle, conversation)
    if type(handle) ~= "table" or type(handle.results) ~= "table" then return nil, "expected a tool handle" end
    local results, problem = nefor.json.mark_array({}), nil
    for i, ref in ipairs(handle.results) do
      local kind, value = ref.settlement.constructor, ref.settlement.value
      local result = { id = ref.id, name = ref.name }
      if ref.origin.constructor == "Conversation" and ref.origin.value ~= conversation then
        problem = "wrong tool conversation"
      elseif kind == "Interrupted" or kind == "Unanswered" then
        result.error = value
      else
        local reply = (calls[value] or {}).reply
        calls[value] = nil
        if not reply or (kind == "Failed") ~= (reply.error ~= nil) then
          problem = problem or "missing or mismatched tool result at index " .. i
        else
          result.output = reply.output
          if result.output == nil then result.output = reply.result end
          result.error, result.output_path = reply.error, reply.output_path
          result.full_tool_output_path = reply.full_tool_output_path
          result.completion_delivery = reply.completion_delivery
        end
      end
      results[i] = result
    end
    if problem then return nil, problem end
    return results
  end
  return index
end

function M.unused(node, handle, reason)
  if not handle or not handle.firing_id then return end
  local slots = nefor.json.mark_array({})
  for i, ref in ipairs(handle.results) do
    local kind = ref.settlement.constructor
    if kind ~= "Interrupted" then
      slots[#slots + 1] = { index = i, id = ref.id, name = ref.name,
        conversation_id = ref.origin.constructor == "Conversation" and ref.origin.value or nil,
        status = (kind == "Returned" or kind == "Started") and "ok" or "error" }
    end
  end
  if #slots > 0 then
    node.publish { kind = "mag.diagnostic", run_id = node.run_id, from = handle.executor,
      diagnostic = { kind = "unused_tool_results", firing_id = handle.firing_id, reason = reason, slots = slots } }
  end
end

return M
