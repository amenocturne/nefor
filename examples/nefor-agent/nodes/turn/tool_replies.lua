-- What the tools replied to the models of this config.
--
-- The graph runs the tools and hands the model a list of results, which says how
-- each call went and names the reply by the id of its `tool.result` message. The
-- reply itself is taken from here. A list can go through an inbox first, so a
-- reply is kept until its list comes, or until the turn that asked for it ends.
local M = {}

function M.new()
  local calls = {} -- by id, from the call on: { run_id, conversation, reply }
  local replies = {}

  local function drop(field, value)
    for id, call in pairs(calls) do
      if call[field] == value then calls[id] = nil end
    end
  end

  -- See a message. `conversations` holds those of the models that take from here.
  function replies.observe(body, conversations)
    local invocation = body.invocation
    if body.kind == "tool.result" then
      if calls[body.id] then calls[body.id].reply = body end
    elseif invocation and body.id == invocation.capability_id and conversations[invocation.conversation_id] then
      calls[body.id] = { run_id = invocation.run_id, conversation = invocation.conversation_id }
    elseif body.kind == "mag.run_complete" or body.kind == "mag.run_failed" then
      drop("run_id", body.run_id)
    end
  end

  -- The late reply of an interrupted call must not wait for the end of the run.
  function replies.turn_ended(conversation) drop("conversation", conversation) end

  local function take_one(result, index, conversation)
    local how, value = result.settlement.constructor, result.settlement.value
    if result.origin.constructor == "Conversation" and result.origin.value ~= conversation then
      return nil, "wrong tool conversation"
    end
    -- These have no reply; the value says why.
    if how == "Interrupted" or how == "Unanswered" then
      return { id = result.id, name = result.name, error = value }
    end
    local reply = calls[value] and calls[value].reply
    calls[value] = nil
    if not reply or (how == "Failed") ~= (reply.error ~= nil) then
      return nil, "missing or mismatched tool result at index " .. index
    end
    local output = reply.output
    if output == nil then output = reply.result end
    return { id = result.id, name = result.name, output = output, error = reply.error, output_path = reply.output_path,
      full_tool_output_path = reply.full_tool_output_path, completion_delivery = reply.completion_delivery }
  end

  -- The replies a list of results names, for the model with this conversation.
  function replies.take(handle, conversation)
    local taken, problem = {}, nil
    for i, result in ipairs(handle.results) do
      local reply, err = take_one(result, i, conversation)
      taken[i], problem = reply, problem or err
    end
    if problem then return nil, problem end
    return taken
  end

  return replies
end

-- Tell the inspector that no model will read these results.
function M.report_unused(publish, run_id, handle, reason, count)
  local slots = nefor.json.mark_array({})
  -- A retired batch can have a reply for a later call but not the first.
  for i = 1, count or #handle.results do
    local result = handle.results[i]
    local how = result and result.settlement.constructor
    if how and how ~= "Interrupted" then
      slots[#slots + 1] = { index = i, id = result.id, name = result.name,
        conversation_id = result.origin.constructor == "Conversation" and result.origin.value or nil,
        status = (how == "Returned" or how == "Started") and "ok" or "error" }
    end
  end
  if #slots == 0 then return end
  publish { kind = "mag.diagnostic", run_id = run_id, from = handle.executor,
    diagnostic = { kind = "unused_tool_results", firing_id = handle.firing_id, reason = reason, slots = slots } }
end

return M
