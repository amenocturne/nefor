local usage = require("frontend.chat.usage_view")

local current = os.time { year = 2026, month = 6, day = 15, hour = 12, min = 0, sec = 0 }
local function read_clock() return current end

local function subscription(reset_at)
  return {
    kind = "subscription",
    windows = { { used_percent = 33, reset_at = reset_at } },
  }
end

local same_day = os.time { year = 2026, month = 6, day = 15, hour = 17, min = 21, sec = 0 }
assert(usage.footer(subscription(same_day), read_clock, os.date) == "◕ 67% until 17:21")

local future_date = os.time { year = 2026, month = 6, day = 22, hour = 17, min = 21, sec = 0 }
assert(usage.footer(subscription(future_date), read_clock, os.date) == "◕ 67% until Jun 22 17:21")

local future_year = os.time { year = 2027, month = 1, day = 3, hour = 8, min = 5, sec = 0 }
assert(usage.footer(subscription(future_year), read_clock, os.date) == "◕ 67% until Jan 3, 2027 08:05")

assert(usage.footer({ kind = "monetary", amount = "0.01234", currency = "USD" }, read_clock, os.date) == "$0.01234")
assert(usage.footer({ kind = "free" }, read_clock, os.date) == "free")
assert(usage.footer({ kind = "unknown" }, read_clock, os.date) == nil)
assert(usage.markdown_value({ kind = "free" }, read_clock, os.date) == "**Free**")
assert(usage.markdown_value({ kind = "unknown" }, read_clock, os.date) == "Usage data is unavailable.")

-- The local day changes between two resets in one /usage render.
local before_midnight = os.time { year = 2026, month = 6, day = 14, hour = 23, min = 59, sec = 59 }
local after_midnight = before_midnight + 1
local samples = { before_midnight, after_midnight }
local reads = 0
local function advancing_clock()
  reads = reads + 1
  return assert(samples[reads], "unexpected clock read")
end
local snapshot = { { usage_id = "mock/subscription", usage = {
  kind = "subscription",
  windows = {
    { used_percent = 10, reset_at = same_day },
    { used_percent = 20 },
    { used_percent = 30, reset_at = same_day },
  },
} } }
assert(usage.markdown(snapshot, advancing_clock, os.date) == [[### mock/subscription

**Primary window**
10% used · 90% available
Resets at Jun 15 17:21

**Secondary window**
20% used · 80% available

**Secondary window**
30% used · 70% available
Resets at 17:21]])
assert(reads == 2)

local function no_clock()
  error("a usage value without a reset must not read the clock")
end
assert(usage.footer(subscription(), no_clock, os.date) == "◕ 67%")
assert(usage.footer({ kind = "free" }, no_clock, os.date) == "free")
assert(usage.markdown_value(subscription(), no_clock, os.date) == "**Primary window**\n33% used · 67% available")
