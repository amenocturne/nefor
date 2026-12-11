local M = {}

-- The status line follows both paid providers' usage.
local function statusline_subscription(usage_ids)
  return { subscription_id = "example-statusline", usage_ids = { usage_ids.chatgpt, usage_ids.openrouter } }
end

-- The plan's rate-limit windows, read from the provider's account.
function M.chatgpt(usage_ids)
  return {
    subscribe = statusline_subscription(usage_ids),
    exposures = {
      { usage_id = usage_ids.chatgpt, initial = { kind = "unknown" } },
    },
    subscription = {
      usage_id = usage_ids.chatgpt,
      request_kind = "chatgpt.usage.requested",
      updated_kind = "chatgpt.usage.updated",
      error_kind = "chatgpt.usage.error",
      extract = require("chatgpt-provider").usage_reading,
    },
  }
end

-- Opt in to reply costs and add them up for the session.
function M.openrouter(usage_ids)
  return {
    request_additions = { usage = { include = true } },
    usage = {
      subscribe = statusline_subscription(usage_ids),
      exposures = {
        { usage_id = usage_ids.openrouter, initial = { kind = "unknown" } },
      },
      contributions = {
        {
          usage_id = usage_ids.openrouter,
          extension = "cost",
          byok_extension = "is_byok",
          currency = "USD",
          event_kind = "openrouter.usage.cost_contribution.recorded",
        },
      },
    },
  }
end

return M
