-- Ends what a nefor left open that was killed: a turn, an answer that was coming, calls
-- whose results never came, a compaction.
--
-- Nobody goes on with them. But as long as they are open, the person can't go back to an
-- earlier prompt, nothing after them can be compacted, and some services refuse a request
-- that has a call without a result. So when the session is opened again, the manager writes
-- down that they are over.

local domain = require("libs.conversation-manager.domain")

local M = {}

local WHY = "Nefor stopped before "

-- `record` is the manager's (runtime.lua).
function M.close(conversation, record)
  local function add(kind, id, fact)
    fact.kind, fact.conversation_id, fact.event_id = kind, conversation.id, ("left-open:%s:%s"):format(kind, id)
    record(fact)
  end

  local compaction = domain.pending_compaction(conversation)
  if compaction then
    add("context_compaction_failed", compaction.request_id, { request_id = compaction.request_id,
      provider = compaction.provider, model = compaction.model, epoch_id = compaction.epoch_id, history_id = compaction.history_id,
      error = { code = "compaction_interrupted", message = WHY .. "this compaction finished. The full conversation is kept." } })
  end

  local function end_messages(of_tools, kind)
    for _, message in ipairs(conversation.messages) do
      if message.status == "open" and (message.role == "tool") == of_tools then
        add(kind, message.id, { message_id = message.id })
      end
    end
  end
  end_messages(false, "message_interrupted")

  local answered = {} -- the calls that have their message of the role tool
  for _, message in ipairs(conversation.messages) do
    if message.tool_exchange_id then answered[message.tool_exchange_id] = true end
  end
  for _, call in ipairs(conversation.exchanges) do
    if call.status == "call_open" then
      add("tool_call_completed", call.id, { exchange_id = call.id, call = { arguments = {} } })
    end
    if call.status == "call_completed" then
      if not answered[call.id] then
        add("message_started", call.id, { message_id = "left-open:" .. call.id, role = "tool",
          tool_call_id = call.tool_call_id, turn_id = conversation.message_by_id[call.message_id].turn_id })
      end
      add("tool_error_recorded", call.id, { exchange_id = call.id, error = WHY .. "this tool returned",
        error_format = "prefixed" })
    end
  end
  end_messages(true, "message_completed")

  for _, turn in ipairs(conversation.turns) do
    if turn.status == "open" then
      add("turn_interrupted", turn.id, { turn_id = turn.id, detail = { reason = WHY .. "this turn ended" } })
    end
  end
end

return M
