-- The notice shown while a provider waits before it tries a request again. The provider
-- reports it itself (routes.lua), or the conversation records it (chat/conversation.lua).
local chat = require("nefor.chat_protocol")

local M = {}

-- The next attempt takes a moment to show something, so the notice outlives the wait.
local AFTER_REPORTED_MS = 1500
local AFTER_RECORDED_MS = 3500

-- A node of the graph can ask the model again at once: then there is no delay.
function M.text(reason, delay_ms)
  local wait = delay_ms and (" in %d s"):format(math.ceil(delay_ms / 1000)) or ""
  return "Retrying" .. wait .. ": " .. reason
end

-- With a `phase`, the provider's message says itself when it tries again. Without one it is
-- only the reason.
function M.toast(report)
  return chat.toast {
    id = report.request_id, request_id = report.request_id, provider = report.provider,
    text = report.phase and report.message or M.text(report.message, report.delay_ms),
    level = "warn", ttl_ms = report.delay_ms + AFTER_REPORTED_MS,
  }
end

function M.ttl_ms(delay_ms)
  return AFTER_RECORDED_MS + (delay_ms or 0)
end

return M
