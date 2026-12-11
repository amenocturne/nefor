-- The full file reply is live input for MAG, not conversation history. An
-- ordered marker lets MAG receive it without broadcasting file contents or
-- copying them into the session journal. Replay folds the conversation
-- manager's accepted tool_result_recorded or tool_error_recorded fact with
-- its bounded text, without re-reading the file.
-- Inspector replies also travel privately, to the TUI rather than the journal.
local M = {}

function M.new()
  local transport = {
    now = nefor.engine.now, encode = nefor.json.encode,
    check_frame = nefor.engine.check_frame, try_send = nefor.engine.try_send,
    mint = require("core.envelope").uuid_lite,
  }
  local function with_transport(options)
    return setmetatable(options, { __index = transport })
  end

  local function file_reply(options)
    return require("libs.compositors.private-tool-replies").new(with_transport(options))
  end

  local function settlement(options)
    return require("libs.conversation-manager.settlement-ingress").new(with_transport(options))
  end

  local function inspector()
    return require("libs.conversation-manager.inspector-transport").new(transport)
  end

  return { file_reply = file_reply, settlement = settlement, inspector = inspector }
end

return M
