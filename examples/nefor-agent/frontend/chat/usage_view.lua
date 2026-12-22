-- What an account has used, as text: a short one for the status line, and
-- Markdown for the /usage popup. An account's usage is a plan's windows
-- (`subscription`), a cost (`monetary`), `free` or `unknown`.
local M = {}

local function clamp_percent(value)
  local n = tonumber(value)
  if n == nil then return nil end
  if n < 0 then return 0 end
  if n > 100 then return 100 end
  return math.floor(n + 0.5)
end

local function available_percent(window)
  local used = clamp_percent(window.used_percent)
  return used and (100 - used) or nil
end

local function gauge(pct)
  if pct >= 88 then return "●" end
  if pct >= 63 then return "◕" end
  if pct >= 38 then return "◑" end
  if pct >= 13 then return "◔" end
  return "○"
end

local MONTHS = { "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec" }

local function format_reset_time(reset, current)
  local time = string.format("%02d:%02d", reset.hour, reset.min)
  if reset.year == current.year and reset.yday == current.yday then return time end
  local date = string.format("%s %d", MONTHS[reset.month], reset.day)
  return reset.year == current.year and (date .. " " .. time)
    or string.format("%s, %d %s", date, reset.year, time)
end

local function reset_time(window, read_clock, local_date)
  local timestamp = tonumber(window.reset_at)
  if timestamp == nil or timestamp <= 0 then return nil end
  local reset = local_date("*t", timestamp)
  -- Sample for each displayed reset, not once for the whole render.
  local current = local_date("*t", read_clock())
  return format_reset_time(reset, current)
end

-- The status line's text for one account, and the percentage left of a plan.
-- Nothing when the account isn't known.
function M.footer(usage, read_clock, local_date)
  if not usage then return nil end
  if usage.kind == "monetary" then
    return usage.currency == "USD" and "$" .. usage.amount or usage.amount .. " " .. usage.currency
  end
  if usage.kind == "free" then return "free" end
  local window = usage.kind == "subscription" and usage.windows[1]
  local available = window and available_percent(window)
  if not available then return nil end
  local text = string.format("%s %d%%", gauge(available), available)
  local reset = reset_time(window, read_clock, local_date)
  if reset then text = text .. " until " .. reset end
  return text, available
end

local function window_title(window, fallback)
  local seconds = tonumber(window.window_seconds)
  if seconds == 18000 then return "5-hour window" end
  if seconds == 604800 then return "Weekly window" end
  if seconds and seconds > 0 and seconds % 3600 == 0 then return tostring(seconds / 3600) .. "-hour window" end
  return fallback
end

local function window_markdown(window, fallback, read_clock, local_date)
  local used, available = clamp_percent(window.used_percent), available_percent(window)
  if not used then return nil end
  local lines = { "**" .. window_title(window, fallback) .. "**",
    string.format("%d%% used · %d%% available", used, available) }
  local reset = reset_time(window, read_clock, local_date)
  if reset then lines[#lines + 1] = "Resets at " .. reset end
  return table.concat(lines, "\n")
end

local UNAVAILABLE = "Usage data is unavailable."

function M.markdown_value(usage, read_clock, local_date)
  if usage.kind == "monetary" then return "**Cost**\n" .. M.footer(usage, read_clock, local_date) end
  if usage.kind == "free" then return "**Free**" end
  if usage.kind == "unknown" then return UNAVAILABLE end
  local sections = {}
  for index, window in ipairs(usage.windows) do
    sections[#sections + 1] = window_markdown(window, index == 1 and "Primary window" or "Secondary window",
      read_clock, local_date)
  end
  if usage.plan then sections[#sections + 1] = "Plan: `" .. usage.plan .. "`" end
  return #sections > 0 and table.concat(sections, "\n\n") or UNAVAILABLE
end

-- Each account under its own heading.
function M.markdown(accounts, read_clock, local_date)
  local sections = {}
  for _, account in ipairs(accounts) do
    sections[#sections + 1] = "### " .. account.usage_id .. "\n\n"
      .. M.markdown_value(account.usage, read_clock, local_date)
  end
  return table.concat(sections, "\n\n")
end

-- The /usage popup. An account is unavailable when its provider is not running
-- here or could not read it, and is awaited until its provider answers.
function M.popup(ids, usage, providers, read_clock, local_date)
  local known, unavailable, waiting = {}, {}, false
  for _, usage_id in ipairs(ids) do
    local value = usage[usage_id]
    if value and value.kind ~= "unknown" then
      known[#known + 1] = { usage_id = usage_id, usage = value }
    elseif value or not providers[usage_id:match("^[^/]+")] then
      unavailable[#unavailable + 1] = usage_id
    else
      waiting = true
    end
  end
  local body = #known > 0 and M.markdown(known, read_clock, local_date)
    or waiting and "Fetching usage…" or UNAVAILABLE
  if #unavailable == 0 then return body end
  return body .. "\n\nUnavailable: `" .. table.concat(unavailable, "`, `") .. "`."
end

return M
