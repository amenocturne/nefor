-- Route ordered file approval and private tool replies in the example. MAG
-- requests admission through the gate; gate verdicts go back to MAG. The Lua
-- tool source consumes ordered execution messages from the log.

local engine = require("nefor.engine_protocol")
local conversation = require("nefor.conversation_protocol")

local tool = require("nefor.tool_protocol")
local M = {}

function M.predicate(gate, source)
  return function(env, peer, origin)
    local body = env.body
    local loss = body.kind == engine.plugin_transport_failed.kind
        or body.kind == engine.plugin_process_terminated.kind
        or body.kind == engine.plugin_delivery_lost.kind
    if origin == "engine" then
      return env.from == "engine" and loss and ((peer == "mag" and (body.plugin == gate or body.plugin == "mag"))
        or ((peer == "mag" or peer == gate) and body.plugin == source))
    end
    if loss then return false end
    if body.kind == tool.pending_result_kind then
      return origin == "step" and env.from == source and peer == "mag", "private_tool_reply"
    end
    if body.kind == conversation.inspector_request_pending.kind then return false end
    if body.kind == conversation.inspector_reply_pending.kind then
      return origin == "step" and env.from == "conversation-manager" and peer == "nefor-tui"
    end
    if body.kind == "tool.file_allowed" or body.file_approval_id then
      return origin == "step" and env.from == gate and peer == "mag"
    end
    if body.kind == "chat.tool.permission_closed" then
      return origin == "step" and (env.from == gate or env.from == "mag") and peer == "nefor-tui"
    end
    if env.from == "mag" and body.kind == gate .. ".tool.invoke" and body.file_approval then
      return origin == "step" and peer == gate
    end
    if body.kind == source .. ".file.execute"
        or body.kind == source .. ".file.detach"
        or body.kind == source .. ".file.abandon" then
      -- Only the Lua source consumes these from the ordered log.
      return false
    end
    return true
  end
end

function M.dispatch(route, after_dispatch, receipts)
  local ncp = require("core.ncp")
  local selected = route
  if receipts then
    selected = function(env, peer, origin, index)
      local allowed, scope = route(env, peer, origin)
      if allowed and peer == "nefor-tui" and (origin == "step" or origin == "attach") then
        receipts.select(env, origin, index)
      end
      return allowed, scope
    end
  end
  return function(log)
    ncp.dispatch(log, selected, receipts ~= nil)
    if after_dispatch then after_dispatch(log) end
  end
end

function M.new(gate, source, after_dispatch)
  return M.dispatch(M.predicate(gate, source), after_dispatch)
end

return M
