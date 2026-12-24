-- How the results of tools come to conversation-manager.
--
-- A result can be long, and once it is recorded it is on the bus for everybody. So that it
-- isn't there twice, it is left here, and a short message goes over the bus in its place:
-- when the manager reads that, it takes the result, in its order among all facts.

local envelope = require("core.envelope")
local protocol = require("nefor.conversation_protocol")

local M = {}

-- A text that shares the room of the next request with other results.
local function is_result(fact)
  return fact.allocation == "continuation"
    and (fact.kind == "tool_result_recorded" and type(fact.result) == "string" or fact.kind == "tool_error_recorded")
end

function M.new()
  local waiting = {} -- the results left here, by the token in the message about each
  local settlements = {}

  -- For who runs the tools: `message` is { from, body }. Leaves its fact here and says so on
  -- the bus. Returns false for anything but the result of a tool; that goes over the bus
  -- itself.
  function settlements.publish(message)
    local body = message.body
    if body.kind ~= protocol.fact_append.kind or not is_result(body.fact) then return false end
    local token = envelope.uuid_lite()
    waiting[token] = body.fact
    envelope.emit_as(message.from, nil, protocol.tool_settlement_pending {
      token = token, event_id = body.fact.event_id, conversation_id = body.fact.conversation_id,
    })
    return true
  end

  -- For the manager.
  function settlements.take(token)
    local fact = waiting[token]
    waiting[token] = nil
    return fact
  end

  return settlements
end

return M
