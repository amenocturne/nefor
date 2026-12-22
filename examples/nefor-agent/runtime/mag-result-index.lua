-- Each model joins tool.result to its original invocation, even when the
-- graph sends the handle through an inbox before returning it to the model.
local M = {}

function M.new(accepts_standalone)
  local pending, runs = {}, {}
  local index = {}

  local function release(batch)
    for _, entry in pairs(batch.entries) do pending[entry.id] = nil end
  end

  local function standalone_consumer(nodes, retiring)
    if not accepts_standalone then return false end
    for id, node in pairs(nodes) do
      if id ~= retiring and accepts_standalone(node) then return true end
    end
    return false
  end

  local function remove(run_id, firing_id)
    local run = runs[run_id]
    local batch = run and run[firing_id]
    if not batch then return end
    release(batch)
    run[firing_id] = nil
    if not next(run) then runs[run_id] = nil end
    return batch
  end

  function index.observe(body, models)
    local invocation = body.invocation
    local slot = invocation and invocation.tool_slot
    if slot and body.id == invocation.capability_id and models[invocation.run_id] then
      local nodes = models[invocation.run_id]
      local owner = invocation.model_actor_id
      if owner == invocation.actor_id then
        if not standalone_consumer(nodes) then return end
        owner = nil
      elseif not nodes[owner] then return end
      local run = runs[invocation.run_id] or {}
      runs[invocation.run_id] = run
      local batch = run[slot.firing_id] or { executor = invocation.actor_id, owner = owner, entries = {} }
      run[slot.firing_id] = batch
      if batch.entries[slot.index] then return end
      local entry = { id = body.id, name = body.name, conversation = invocation.conversation_id }
      batch.entries[slot.index], pending[body.id] = entry, entry
    elseif body.kind == "tool.result" then
      local entry = pending[body.id]
      if not entry then return end
      pending[body.id], entry.reply = nil, body
    elseif body.kind == "mag.diagnostic" and body.diagnostic and body.diagnostic.kind == "unused_tool_results" then
      remove(body.run_id, body.diagnostic.firing_id)
    elseif body.kind == "graph.node.cancel" and body.reason == "retired" then
      local nodes = models[body.run_id]
      if not nodes or not nodes[body.node_id] then return end
      local standalone = standalone_consumer(nodes, body.node_id)
      for firing, batch in pairs(runs[body.run_id] or {}) do
        if batch.owner == body.node_id or (not batch.owner and not standalone) then
          remove(body.run_id, firing)
        end
      end
    -- Graceful interruption still delivers handles with completed slots.
    elseif body.kind == "mag.run_complete" or body.kind == "mag.run_failed" then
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
    if batch and batch.executor ~= handle.executor then return nil, "wrong tool executor" end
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
    remove(run_id, handle.firing_id)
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
