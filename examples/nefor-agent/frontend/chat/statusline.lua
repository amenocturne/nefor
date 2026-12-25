-- The line under the input: permission mode, model, account usage and context
-- (context_bar.lua).
local tui = require("libs.tui.primitives")
local common = require("frontend.chat.common")
local context_bar = require("frontend.chat.context_bar")
local usage_view = require("frontend.chat.usage_view")
local C = common.C

local M = {}

local MODE = {
  safe = { text = "SAFE", fg = C.status_ok, bold = true },
  auto = { text = "AUTO", fg = C.status_warn, bold = true },
  yolo = { text = "YOLO", fg = C.status_danger, bold = true },
}
local DIVIDER = { text = " │ ", fg = C.status_dim }

-- Why there is nothing to measure yet, if so, and in which style to say it.
local function waiting_for(state, has_provider)
  if not state.session_id or state.opening then return "Opening session…" end
  if not state.provider then return nil end
  -- A saved session can have one that the settings don't start any more.
  if not has_provider(state.provider) then
    return ('The provider "%s" isn\'t started here. Choose another one with /model'):format(state.provider),
      common.STYLE.status_danger
  end
  local status = (state.providers[state.provider] or {}).status
  if not status then return "Waiting for provider status…" end
  if status ~= "connected" then return "Provider not connected" end
end

local function model_span(state)
  local model = state.model
  if (state.reasoning_effort or "") ~= "" then model = model .. " · " .. state.reasoning_effort end
  return { text = model, fg = C.system }
end

-- What is left of a plan turns yellow and red as it runs out.
local function usage_span(usage)
  local text, left = usage_view.short(usage)
  if not text then return nil end
  left = left or 100
  return { text = text, fg = left <= 10 and C.status_danger or left <= 25 and C.status_warn or C.system }
end

-- The mode, the model and the accounts, with a line between them.
local function names(state, usage_ids)
  local spans = { MODE[state.gate_mode] }
  local function add(span)
    if not span then return end
    if #spans > 0 then spans[#spans + 1] = DIVIDER end
    spans[#spans + 1] = span
  end
  add(model_span(state))
  for _, usage_id in ipairs(usage_ids) do add(usage_span(state.usage[usage_id])) end
  return spans
end

function M.view(state, usage_ids, has_provider)
  local waiting, style = waiting_for(state, has_provider)
  if waiting then return common.text(waiting, style or common.STYLE.status_dim, "ellipsis") end

  local context = context_bar.view(state.current_context_tokens, state.max_tokens, state.max_context_tokens)
  local measured = ("%4s · %-4s "):format(context.used, context.percent .. "%")
  local function spans(list) return tui.spans { spans = list, wrap = "none" } end
  -- The numbers always show in full. The names and the bar share the rest, and with loose
  -- fit short names don't push the bar away.
  return tui.row { children = {
    tui.expanded { flex = 3, loose = true, child = spans(names(state, usage_ids)) },
    spans { DIVIDER, { text = measured, fg = C.system } },
    tui.expanded { loose = true, child = spans(context.bar) },
  } }
end

return M
