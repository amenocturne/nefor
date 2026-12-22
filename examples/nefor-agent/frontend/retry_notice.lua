-- Derive ephemeral UI notices from already-admitted provider progress.
-- Only the safe message and retry display fields cross the frontend wire.
local chat = require("nefor.chat_protocol")

local M = {}

-- Keep the display duration in the exact JSON integer range, with ample
-- headroom for the TUI to add its process-relative clock without wrapping.
local MAX_DISPLAY_TTL_MS = (1 << 53) - 1
local DISPLAY_GRACE_MS = 1500
local MIN_DISPLAY_TTL_MS = 3500

local function transport_retry(body)
  return body.event == "retry" and (body.phase == "attempt" or body.phase == "round")
end

function M.eligible(body)
  local delay = body.delay_ms
  return transport_retry(body)
    and type(body.request_id) == "string" and body.request_id ~= ""
    and type(body.message) == "string" and body.message ~= ""
    and type(delay) == "number" and delay >= 0 and delay <= MAX_DISPLAY_TTL_MS - DISPLAY_GRACE_MS
end

function M.toast(body)
  if not M.eligible(body) then return end
  return chat.toast {
    id = body.request_id, request_id = body.request_id, provider = body.provider,
    text = body.message, level = "warn", ttl_ms = body.delay_ms + DISPLAY_GRACE_MS,
  }
end

function M.text(reason, provenance)
  local delay = provenance.delay_ms
  local wait = type(delay) == "number" and (" in %d s"):format(math.ceil(delay / 1000)) or ""
  return "Retrying" .. wait .. ": " .. tostring(reason)
end

-- A recorded retry's notice stays up until the next attempt starts, and long
-- enough to read when that is at once.
function M.ttl_ms(provenance)
  local delay = type(provenance) == "table" and provenance.delay_ms
  return MIN_DISPLAY_TTL_MS + (type(delay) == "number" and delay or 0)
end

return M
