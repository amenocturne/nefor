local usage = require("nefor.usage_view")

local now = os.time { year = 2026, month = 6, day = 15, hour = 12, min = 0, sec = 0 }

local function subscription(reset_at)
  return {
    kind = "subscription",
    windows = { { used_percent = 33, reset_at = reset_at } },
  }
end

local same_day = os.time { year = 2026, month = 6, day = 15, hour = 17, min = 21, sec = 0 }
assert(usage.footer(subscription(same_day), now, os.date) == "◕ 67% until 17:21")

local future_date = os.time { year = 2026, month = 6, day = 22, hour = 17, min = 21, sec = 0 }
assert(usage.footer(subscription(future_date), now, os.date) == "◕ 67% until Jun 22 17:21")

local future_year = os.time { year = 2027, month = 1, day = 3, hour = 8, min = 5, sec = 0 }
assert(usage.footer(subscription(future_year), now, os.date) == "◕ 67% until Jan 3, 2027 08:05")

assert(usage.footer({ kind = "monetary", amount = "0.01234", currency = "USD" }, now, os.date) == "$0.01234")
assert(usage.footer({ kind = "free" }, now, os.date) == "free")
assert(usage.footer({ kind = "unknown" }, now, os.date) == nil)
assert(usage.markdown_value({ kind = "free" }, now, os.date) == "**Free**")
assert(usage.markdown_value({ kind = "unknown" }, now, os.date) == "Usage data is unavailable.")
