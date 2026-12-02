-- A one-shot receipt join for one privately owned output arrival. No result
-- bytes are written by this module. The caller must pass only live canonical
-- manager acknowledgements and still own the original artifact snapshot.
local M = {}

local function text(value) return type(value) == "string" and #value > 0 end

function M.new(owner, expected, accepted, fallback, observed)
  local rows, total, completed = {}, 0, 0
  local done = false
  local function finish(ok)
    if done then return end
    done, rows = true, {}
    if ok then accepted() else fallback() end
  end
  if #expected == 0 then return end
  for _, item in ipairs(expected) do
    if not text(item.exchange_id) or not text(item.message_id) or not text(item.result_event_id)
        or not text(item.message_event_id) or item.result_event_id == item.message_event_id
        or rows[item.result_event_id] or rows[item.message_event_id]
        or type(item.result) ~= "string" then return end
    local pair = { exchange_id = item.exchange_id, message_id = item.message_id, result = item.result }
    rows[item.result_event_id] = { pair = pair, result = true }
    rows[item.message_event_id] = { pair = pair }
    total = total + 1
  end
  local function observe(body)
    if done or type(body) ~= "table" then return end
    local event = body.event
    local id = type(event) == "table" and event.event_id or body.event_id
    local row = rows[id]
    if not row then return end
    if body.kind ~= "conversation.fact.recorded" or body.duplicate ~= false or type(event) ~= "table"
        or body.session_id ~= owner.session_id or event.conversation_id ~= owner.conversation_id
        or event.turn_id ~= owner.turn_id or event.run_id ~= owner.run_id or event.actor_id ~= owner.actor_id
        or math.type(event.sequence) ~= "integer" or event.sequence < 1 then finish(false); return end
    local pair = row.pair
    if row.result then
      if pair.sequence or event.kind ~= "tool_result_recorded" or event.allocation ~= "continuation"
          or event.exchange_id ~= pair.exchange_id
          or event.result ~= pair.result or event.original_size ~= #pair.result then finish(false); return end
      pair.sequence = event.sequence
      if observed then observed(id, event.sequence) end
    else
      if not pair.sequence or pair.completed or event.kind ~= "message_completed" or event.message_id ~= pair.message_id
          or event.sequence <= pair.sequence then finish(false); return end
      pair.completed = true
      if observed then observed(id, event.sequence) end
      completed = completed + 1
      if completed == total then finish(true) end
    end
  end
  return { observe = observe, fallback = function() finish(false) end }
end

return M
