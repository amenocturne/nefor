-- What an account has used, as text: a short one for the status line, and Markdown for the
-- /usage popup. An account's usage is a plan's windows (`subscription`), a cost
-- (`monetary`), `free` or `unknown`.
local M = {}

local UNAVAILABLE = "Usage data is unavailable."

local function used_percent(window)
  return math.floor(math.max(0, math.min(100, window.used_percent)) + 0.5)
end

local function gauge(percent)
  if percent >= 88 then return "●" end
  if percent >= 63 then return "◕" end
  if percent >= 38 then return "◑" end
  if percent >= 13 then return "◔" end
  return "○"
end

local MONTHS = { "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec" }

-- When a window starts again: the time, with the date when that isn't today.
local function reset_time(window)
  if (window.reset_at or 0) <= 0 then return nil end
  local reset, now = os.date("*t", window.reset_at), os.date("*t", os.time())
  local time = ("%02d:%02d"):format(reset.hour, reset.min)
  if reset.year == now.year and reset.yday == now.yday then return time end
  local day = ("%s %d"):format(MONTHS[reset.month], reset.day)
  if reset.year ~= now.year then day = day .. ", " .. reset.year end
  return day .. " " .. time
end

local function cost(usage)
  local amount = ("%.4f"):format(usage.amount)
  return usage.currency == "USD" and "$" .. amount or amount .. " " .. usage.currency
end

-- The status line's text for one account, and the percentage left of a plan. Nothing when
-- the account isn't known.
function M.short(usage)
  if not usage or usage.kind == "unknown" then return nil end
  if usage.kind == "monetary" then return cost(usage) end
  if usage.kind == "free" then return "free" end
  local window = usage.windows[1]
  if not window then return nil end
  local left = 100 - used_percent(window)
  local text, reset = ("%s %d%%"):format(gauge(left), left), reset_time(window)
  return reset and text .. " until " .. reset or text, left
end

-- === The /usage popup ===

local function window_title(window, place)
  local seconds = window.window_seconds
  if seconds == 18000 then return "5-hour window" end
  if seconds == 604800 then return "Weekly window" end
  if seconds and seconds % 3600 == 0 then return seconds // 3600 .. "-hour window" end
  return place == 1 and "Primary window" or "Secondary window"
end

local function plan(usage)
  local sections = {}
  for place, window in ipairs(usage.windows) do
    local used, reset = used_percent(window), reset_time(window)
    sections[place] = ("**%s**\n%d%% used · %d%% available"):format(window_title(window, place), used, 100 - used)
      .. (reset and "\nResets at " .. reset or "")
  end
  if usage.plan then sections[#sections + 1] = "Plan: `" .. usage.plan .. "`" end
  return #sections > 0 and table.concat(sections, "\n\n") or UNAVAILABLE
end

local function in_full(usage)
  if usage.kind == "monetary" then return "**Cost**\n" .. cost(usage) end
  if usage.kind == "free" then return "**Free**" end
  return plan(usage)
end

-- Each account under its own heading. One is unavailable when its provider is not running
-- here or could not read it, and is awaited until its provider answers.
function M.popup(ids, usage, providers)
  local known, unavailable, waiting = {}, {}, false
  for _, usage_id in ipairs(ids) do
    local value = usage[usage_id]
    if value and value.kind ~= "unknown" then
      known[#known + 1] = "### " .. usage_id .. "\n\n" .. in_full(value)
    elseif value or not providers[usage_id:match("^[^/]+")] then
      unavailable[#unavailable + 1] = usage_id
    else
      waiting = true
    end
  end
  local body = #known > 0 and table.concat(known, "\n\n") or waiting and "Fetching usage…" or UNAVAILABLE
  if #unavailable == 0 then return body end
  return body .. "\n\nUnavailable: `" .. table.concat(unavailable, "`, `") .. "`."
end

return M
