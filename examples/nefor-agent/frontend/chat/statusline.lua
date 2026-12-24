-- The line under the input: permission mode, model, account usage and context
-- (context_bar.lua). Also the banner an empty chat starts with.

local tui = require("libs.tui.primitives")
local common = require("frontend.chat.common")
local C       = common.C
local STYLE   = common.STYLE
local context_bar = require("frontend.chat.context_bar")
local usage_view = require("frontend.chat.usage_view")
local quota_policy = require("frontend.chat.quota_policy")
local M = {}

local MODE = {
  safe = { text = "SAFE", fg = C.status_ok, bold = true },
  auto = { text = "AUTO", fg = C.status_warn, bold = true },
  yolo = { text = "YOLO", fg = C.status_danger, bold = true },
}

local function model_span(state)
  local model = state.model or state.last_turn_model
  if not model then return { text = "Start chatting to see stats", fg = C.status_dim } end
  if (state.reasoning_effort or "") ~= "" then model = model .. " · " .. state.reasoning_effort end
  return { text = model, fg = C.system }
end

-- What is left of a plan turns yellow and red as it runs out.
local function usage_span(usage)
  local text, left = usage_view.footer(usage, os.time, os.date)
  if not text then return nil end
  return { text = text, fg = left and left <= 10 and C.status_danger or left and left <= 25 and C.status_warn or C.system }
end

local function view(state, usage_config)
  local parts = { MODE[state.gate_mode] }
  parts[#parts + 1] = model_span(state)
  if quota_policy.surfaces_enabled(usage_config) then
    for _, usage_id in ipairs(usage_config.statusline_ids or {}) do
      parts[#parts + 1] = usage_span(state.usage[usage_id])
    end
  end
  local identity = {}
  for i, part in ipairs(parts) do
    if i > 1 then identity[#identity + 1] = { text = " │ ", fg = C.status_dim } end
    identity[#identity + 1] = part
  end
  local context = context_bar.segment(state.current_context_tokens, state.max_tokens, state.max_context_tokens)
  local used = context.used.text
  -- Keep the count and percentage visible before dividing space between the
  -- identity and the bar. Loose fit keeps short identities next to the meter.
  return tui.row { gap = 0, children = {
    tui.expanded { flex = 3, fit = "loose",
      child = tui.spans { spans = identity, wrap = "none" } },
    tui.spans { spans = {
      { text = " │ ", fg = C.status_dim },
      { text = string.rep(" ", math.max(0, 4 - #used)) .. used
        .. " · " .. string.format("%-4s", context.percent .. "%") .. " ", fg = C.system },
    }, wrap = "none" },
    tui.expanded { fit = "loose", child = tui.spans { spans = context.bar, wrap = "none" } },
  } }
end

-- Paint the configured banner on a fresh chat. Each line is centered.
local function welcome_banner(lines)
  if #lines == 0 then return nil end
  local rows = {}
  for i, line in ipairs(lines) do
    -- An align takes all the height it can get. Without the limit the first
    -- line would leave none for the others.
    rows[i] = tui.constrained {
      max_height = 1,
      child = tui.align {
        alignment = "center",
        child = tui.text {
          content = line,
          style   = STYLE.status_dim,
          wrap    = "none",
        },
      },
    }
  end
  return tui.align {
    alignment = "center",
    child = tui.column { gap = 0, children = rows },
  }
end

-- Why there is nothing to measure yet, if so.
local function waiting_for(state)
  if not state.session_id or state.opening then return "Opening session…" end
  if not state.provider then return nil end
  local status = (state.providers[state.provider] or {}).status
  if not status then return "Waiting for provider status…" end
  if status ~= "connected" then return "Provider not connected" end
end

function M.build(usage_config, welcome_lines)
  return {
    welcome_banner = function() return welcome_banner(welcome_lines) end,
    view = function(state)
      local waiting = waiting_for(state)
      if waiting then return tui.text { content = waiting, style = STYLE.status_dim, wrap = "none" } end
      return view(state, usage_config)
    end,
  }
end

return M
