-- The notice shown while a provider waits before it tries a request again.
local M = {}

-- The next attempt takes a moment to show something, so the notice outlives the wait.
local AFTER_WAIT_MS = 1500

-- What toasts.lua takes, for the `retry` of a provider. With a `phase`, its message says itself
-- when it tries again. Without one it is only the reason.
function M.toast(retry)
  local text = retry.message
  if not retry.phase then text = ("Retrying in %d s: %s"):format(math.ceil(retry.delay_ms / 1000), text) end
  return { id = retry.request_id, text = text, level = "warn", ttl_ms = retry.delay_ms + AFTER_WAIT_MS }
end

return M
