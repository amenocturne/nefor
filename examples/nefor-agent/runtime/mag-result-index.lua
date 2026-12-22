-- Each model joins tool.result to its original invocation, even when the
-- graph sends the handle through an inbox before returning it to the model.
local M = {}

function M.new()
  local pending, runs = {}, {}
  local index = {}

  local function release(batch)
    for _, entry in pairs(batch.entries) do pending[entry.id] = nil end
  end

  function index.observe(body, models)
    local invocation = body.invocation
    local slot = invocation and invocation.tool_slot
    if slot and body.id == invocation.capability_id and models[invocation.run_id] then
      local owner = models[invocation.run_id][invocation.model_actor_id]
      if not owner and invocation.actor_id ~= invocation.model_actor_id then return end
      local run = runs[invocation.run_id] or {}
      runs[invocation.run_id] = run
      local batch = run[slot.firing_id] or { executor = invocation.actor_id, entries = {} }
      run[slot.firing_id] = batch
      if batch.entries[slot.index] then return end
      local entry = { id = body.id, name = body.name, conversation = invocation.conversation_id }
      batch.entries[slot.index], pending[body.id] = entry, entry
    elseif body.kind == "tool.result" then
      local entry = pending[body.id]
      if not entry then return end
      pending[body.id], entry.reply = nil, body
    elseif body.kind == "mag.run_complete" or body.kind == "mag.run_failed" or body.kind == "mag.run_interrupted" then
      for _, batch in pairs(runs[body.run_id] or {}) do
        release(batch)
      end
      runs[body.run_id] = nil
    end
  end

  function index.take(run_id, handle, conversation)
    if type(handle) ~= "table" or type(handle.results) ~= "table" or not handle.firing_id then
      return nil, "expected a tool handle"
    end
    local run = runs[run_id]
    local batch = run and run[handle.firing_id]
    if batch then
      run[handle.firing_id] = nil
      release(batch)
      if batch.executor ~= handle.executor then return nil, "wrong tool executor" end
    end
    local results = nefor.json.mark_array({})
    for i, ref in ipairs(handle.results) do
      local entry = batch and batch.entries[i]
      local reply = entry and entry.reply
      if ref.origin.constructor == "Conversation" and (ref.origin.value ~= conversation
          or (entry and entry.conversation ~= conversation)) then return nil, "wrong tool conversation" end
      local kind = ref.settlement.constructor
      local result = { id = ref.id, name = ref.name }
      if kind == "Interrupted" then
        result.error = ref.settlement.value
      elseif kind == "InvalidArguments" then
        result.error = "Tool arguments must be a JSON object; pass {} for a tool with no arguments."
      elseif not reply or entry.name ~= ref.name or (kind == "Failed") ~= (reply.error ~= nil) then
        return nil, "missing or mismatched tool result at index " .. i
      else
        result.output = reply.output
        if result.output == nil then result.output = reply.result end
        result.error, result.output_path = reply.error, reply.output_path
        result.full_tool_output_path = reply.full_tool_output_path
        result.completion_delivery = reply.completion_delivery
      end
      results[i] = result
    end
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
        status = kind == "Returned" and "ok" or "error" }
    end
  end
  if #slots > 0 then
    node.publish { kind = "mag.diagnostic", run_id = node.run_id, from = handle.executor,
      diagnostic = { kind = "unused_tool_results", firing_id = handle.firing_id, reason = reason, slots = slots } }
  end
end

return M
