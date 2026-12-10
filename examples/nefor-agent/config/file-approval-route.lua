-- Which process receives each log row. Almost every row goes to every
-- process. The exceptions are deliveries that belong to one exchange between
-- two known processes, and so name their peers:
--   - a file call's approval: MAG asks the gate, and the gate's verdict goes
--     back to MAG only;
--   - basic-tools' private replies to MAG, and the conversation reader's
--     replies to the TUI's inspector;
--   - a closed permission prompt, which only the TUI shows;
--   - the file source's own execution rows, which only its Lua actor reads
--     from the log.
--
-- names: { gate, file_source, graph_host, conversation_reader, screen }.

local conversation = require("nefor.conversation_protocol")
local tool = require("nefor.tool_protocol")
local M = {}

function M.predicate(names)
  local gate, source, mag = names.gate, names.file_source, names.graph_host
  local reader, screen = names.conversation_reader, names.screen
  return function(env, peer, origin)
    local body = env.body
    if origin == "engine" then return false end
    if body.kind == tool.pending_result_kind then
      return origin == "step" and env.from == source and peer == mag, "private_tool_reply"
    end
    if body.kind == conversation.inspector_request_pending.kind then return false end
    if body.kind == conversation.inspector_reply_pending.kind then
      return origin == "step" and env.from == reader and peer == screen
    end
    if body.kind == "tool.file_allowed" or body.file_approval_id then
      return origin == "step" and env.from == gate and peer == mag
    end
    if body.kind == "chat.tool.permission_closed" then
      return origin == "step" and (env.from == gate or env.from == mag) and peer == screen
    end
    if env.from == mag and body.kind == gate .. ".tool.invoke" and body.file_approval then
      return origin == "step" and peer == gate
    end
    if body.kind == source .. ".file.execute"
        or body.kind == source .. ".file.detach"
        or body.kind == source .. ".file.abandon" then
      return false
    end
    return true
  end
end

-- The executor's `dispatch` global: deliver new rows by the route above.
function M.new(names)
  local ncp = require("core.ncp")
  local route = M.predicate(names)
  return function(log)
    ncp.dispatch(log, route)
  end
end

return M
