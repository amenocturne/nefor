-- The line under the input: the permission mode, the model, how full its context
-- is, and what the accounts have used, with /usage.
local T = dofile(_repo_root .. "/examples/nefor-agent/tests/chat/harness.lua")
local eq = T.eq

-- === How full the context is ===

local bar = require("frontend.chat.context_bar")

local function text(measured)
  local out = {}
  for i, span in ipairs(measured.bar) do out[i] = span.text end
  return measured.used .. " · " .. measured.percent .. "% " .. table.concat(out)
end

-- The coloured part, one entry per cell: its background, nothing for a divider.
local function cells(measured)
  local out = {}
  for _, span in ipairs(measured.bar) do
    for char in span.text:gmatch(utf8.charpattern) do out[#out + 1] = char == "│" and "" or span.bg end
  end
  return out
end

for _, case in ipairs { -- each part ends at the limit that is written in it
  { { 108000, 272000, 872000 }, "108k · 12%   272k   │     740k      │872k" },
  { { 108000, 272000 }, "108k · 40%              272k             " },
  { { 108000, 272000, 272000 }, "108k · 40%              272k             " },
  { { 1000000, 272000, 872000 }, "1.0M · 115%   272k   │     740k      │872k" },
  { { nil, 272000, 872000 }, "? · ?%   272k   │     740k      │872k" },
  { { 0 }, "0 · ?%               ?               " },
  -- Limits that are close to each other: no yellow part, and no two that look the same.
  { { 950000, 900000, 1000000 }, "950k · 95%           900k           │1.0M" },
  { { 0, 1000000, 1048576 }, "0 · 0%        1000000        │1048576" },
} do
  eq(text(bar.view(table.unpack(case[1], 1, 3))), case[2])
end

do -- the used part fills up from the left, and nothing else moves
  local FILLED = { ["#5F87D7"] = "blue", ["#D7AF5F"] = "yellow", ["#D75F5F"] = "red" }
  local EMPTY = { ["#20304D"] = "blue", ["#463920"] = "yellow", ["#462424"] = "red" }
  local before = 0
  for used = 0, 1000000, 8000 do
    local shown = cells(bar.view(used, 272000, 872000))
    local filled, ended = 0, false
    for i, color in ipairs(shown) do
      local part = i <= 9 and "blue" or i >= 11 and i <= 25 and "yellow" or i >= 27 and "red" or nil
      if part then
        if FILLED[color] then filled = filled + 1 else ended = true end
        assert(not (ended and FILLED[color]), "a gap in the filled part")
        eq(FILLED[color] or EMPTY[color], part, used .. " at " .. i)
      end
    end
    eq(#shown, 30)
    assert(filled >= before)
    before = filled
  end
  eq(before, 28, "full, and no fuller")
  for _, unknown in ipairs { bar.view(nil, 272000, 872000), bar.view(47000) } do
    for _, color in ipairs(cells(unknown)) do assert(color == "" or color == "#30303C") end
  end
end

do -- a provider can leave the sum to nefor; the cost of a whole operation is no answer's
  local from_response = require("nefor.context_usage").from_response
  eq(from_response({ prompt_tokens = 80, completion_tokens = 20 }).total_tokens, 100)
  eq(from_response { total_tokens = 12, billing_components = {} }, nil)
end

-- === The line ===

do
  local chat = T.open(nil, { usage_ids = { "plan/limits" } })
  chat.shows("Waiting for provider status…")
  chat.hears { kind = "chat.auth.status", provider = "another", state = "connected" }
  chat.hears { kind = "chat.auth.status", provider = "p", state = "login_required" }
  chat.shows("Provider not connected")
  chat.hears { kind = "chat.auth.status", provider = "p", state = "connected" }
  chat.uses("p", "m", "high")
  chat.shows("SAFE │ m · high\n")
  chat.shows("   ? · ?%")
  chat.hears { kind = "chat.models.listed", provider = "p", models = { "m" }, context_windows = { m = 272000 } }
  chat.hears { kind = "account_usage.values", values = { { usage_id = "plan/limits", usage = { kind = "free" } } } }
  chat.shows("SAFE │ m · high │ free\n")
  chat.shows("             272k             ")
  for _, mode in ipairs { "safe", "auto", "yolo" } do
    eq(chat.sends("/" .. mode), { "tool-gate.set_mode" })
    eq(chat.published[1].mode, mode)
    chat.hears { kind = "tool-gate.mode_changed", mode = mode }
    chat.shows(mode:upper() .. " │ ")
  end
  eq(T.open { operation = "new" }.screen():find("Opening session…", 1, true) ~= nil, true)
end

do -- a saved session goes on with a provider that isn't started any more
  local chat = T.open(nil, { providers = { p = true } })
  chat.uses("gone", "m")
  chat.shows('The provider "gone" isn\'t started here. Choose another one with /model')
  eq(chat.sends("/compact"), {})
  eq(chat.state.popup.title, "/compact")
  chat.press("escape")
  chat.uses("p", "m")
  chat.shows("Waiting for provider status…")
end

-- === What accounts have used ===

do -- in the status line: what is left, and until when
  local view = require("frontend.chat.usage_view")
  local function at(year, month, day, hour, min) return os.time { year = year, month = month, day = day, hour = hour, min = min } end
  local real_time, now = os.time, at(2026, 6, 15, 12, 0)
  local function plan(used, reset_at) return { kind = "subscription", windows = { { used_percent = used, reset_at = reset_at } } } end
  local cases = {
    { plan(33), "◕ 67%" }, { plan(33, at(2026, 6, 15, 17, 21)), "◕ 67% until 17:21" },
    { plan(100, at(2026, 6, 22, 17, 21)), "○ 0% until Jun 22 17:21" }, { plan(60, at(2027, 1, 3, 8, 5)), "◑ 40% until Jan 3, 2027 08:05" },
    { { kind = "monetary", amount = 0.01234, currency = "USD" }, "$0.0123" },
    { { kind = "monetary", amount = 2, currency = "EUR" }, "2.0000 EUR" }, { { kind = "free" }, "free" }, { { kind = "unknown" }, nil },
  }
  os.time = function() return now end
  for _, case in ipairs(cases) do eq((view.short(case[1])), case[2]) end
  os.time = real_time
end

do -- /usage shows each account as soon as its provider answers
  local chat = T.open(nil, { usage_ids = { "plan/limits", "cost/total", "absent/total" } })
  for _, provider in ipairs { "p", "plan", "cost" } do chat.hears { kind = "chat.auth.status", provider = provider, state = "connected" } end
  local function answers(id, usage) chat.hears { kind = "account_usage.values", values = { { usage_id = id, usage = usage } } } end
  local function popup() return chat.state.popup.body end
  answers("plan/limits", { kind = "unknown" })
  eq(chat.sends("/usage"), { "account_usage.query" })
  eq(chat.published[1].usage_ids, { "plan/limits", "cost/total", "absent/total" })
  eq(popup(), "Fetching usage…\n\nUnavailable: `absent/total`.")
  answers("cost/total", { kind = "monetary", amount = 1.5, currency = "USD" })
  answers("plan/limits", { kind = "unknown", reason = "login required" })
  eq(popup(), "### cost/total\n\n**Cost**\n$1.5000\n\nUnavailable: `plan/limits`, `absent/total`.")
  answers("plan/limits", { kind = "subscription", plan = "pro",
    windows = { { used_percent = 10, window_seconds = 18000 }, { used_percent = 20, window_seconds = 604800 }, { used_percent = 30 },
      { used_percent = 40, window_seconds = 86400 } } })
  eq(popup(), "### plan/limits\n\n**5-hour window**\n10% used · 90% available\n\n**Weekly window**\n20% used · 80% available\n\n"
    .. "**Secondary window**\n30% used · 70% available\n\n**24-hour window**\n40% used · 60% available\n\nPlan: `pro`\n\n### cost/total\n\n**Cost**\n$1.5000\n\nUnavailable: `absent/total`.")
  chat.press("escape")
  answers("plan/limits", { kind = "free" })
  eq(chat.state.popup, nil)
  chat.shows("free │ $1.5")
end

do -- a config can hide all of that
  local help = require("frontend.chat.slash").help
  assert(help(true):find("/usage", 1, true) and not help(false):find("/usage", 1, true))
end
