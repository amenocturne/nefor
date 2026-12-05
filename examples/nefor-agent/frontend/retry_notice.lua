-- Derive ephemeral UI notices from already-admitted provider progress.
-- Only the safe message and retry display fields cross the frontend wire.
local provider = require("nefor.provider_protocol")
local chat = require("nefor.chat_protocol")

local M = {}

-- Keep the display duration in the exact JSON integer range, with ample
-- headroom for the TUI to add its process-relative clock without wrapping.
local MAX_DISPLAY_TTL_MS = (1 << 53) - 1
local DISPLAY_GRACE_MS = 1500

local function transport_retry(body)
  return body.event == "retry" and (body.phase == "attempt" or body.phase == "round")
end

local function is_transport_report(body)
  return type(body) == "table" and body.kind == provider.event_reported.kind and transport_retry(body)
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

function M.direct_project(providers)
  return function(env)
    if not is_transport_report(env.body) then return env end
    if env.type ~= "event" or env.replay or not env.original_broadcast_step
        or providers[env.from] ~= true or env.body.provider ~= env.from then return end
    local toast = M.toast(env.body)
    if toast then return { type = env.type, from = env.from, ts = env.ts, body = toast } end
  end
end

-- NCP attachment can see original steps outside any recorder replay chunk.
-- Keep transient reports off that catch-up path; legacy toast rows are untouched.
function M.route(base)
  return function(env, peer, origin, ...)
    if peer == "nefor-tui" and origin == "attach" and is_transport_report(env.body) then return false end
    return base(env, peer, origin, ...)
  end
end

return M
