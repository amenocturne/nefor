-- The popup that /model opens. The models are grouped by provider, under a header with its
-- login state, and typing filters them:
--
--   <provider>  [connected]
--     model-a
--   ● model-b      the model in use; ◌ is one that its provider hasn't confirmed yet
--
-- The tag repeats what the color says, for terminals without color.
local picker_widget = require("libs.tui.widget.picker")
local common = require("frontend.chat.common")
local model_selection = require("frontend.chat.model_selection")
local STYLE = common.STYLE
local text = common.text
local with = common.with

local M = {}

local TAG = {
  connected = "[connected]", login_required = "[disconnected]", login_in_progress = "[logging in]",
  error = "[disconnected]",
}

local function marker(state, provider, model)
  local asked = state.pending_model_selection
  if asked and provider == asked.provider and model == asked.model then return "◌ " end
  if provider == state.provider and model == state.model then return "● " end
  return "  "
end

-- Why a provider has no model to show.
local function nothing_to_pick(provider, waiting, query)
  if provider.status == "login_in_progress" then return "  (completing login…)" end
  if provider.status ~= "connected" then return "  (log in to load models)" end
  if waiting then return "  (loading…)" end
  return query ~= "" and "  (no matches)" or "  (no models)"
end

-- Every line of the list, and the rows the cursor can reach: { provider, model, line }.
-- `line` is the place of a row among the lines, so each has to stay one line high.
local function layout(state)
  local popup = state.popup
  local lines, rows = {}, {}
  local function add(content, style, wrap) lines[#lines + 1] = text(content, style, wrap) end

  local function add_provider(name)
    local provider, waiting = state.providers[name], popup.awaiting[name]
    local connected = provider.status == "connected"
    add(name .. "  " .. (TAG[provider.status] or "[" .. (provider.status or "unknown") .. "]"),
      connected and STYLE.status_ok or STYLE.status_danger)
    local failure = not waiting and provider.list_error
    if failure then add("  couldn't load the list: " .. failure:gsub("%s+", " "), STYLE.status_danger) end

    local found = false
    for _, model in ipairs(not waiting and provider.models or {}) do
      if model:lower():find(popup.query:lower(), 1, true) then
        add(marker(state, name, model) .. model, STYLE.status)
        rows[#rows + 1] = { provider = name, model = model, line = #lines }
        found = true
      end
    end
    local failure_says_why = failure and connected and popup.query == ""
    if not found and not failure_says_why then
      add(nothing_to_pick(provider, waiting, popup.query), STYLE.status_dim)
    end
  end

  add("search: " .. popup.query, STYLE.status)
  add(("─"):rep(40), STYLE.footer)
  local names = common.sorted_keys(state.providers)
  if #names == 0 then add("No providers registered.", STYLE.status_dim, "word") end
  for index, name in ipairs(names) do
    if index > 1 then add("", STYLE.status) end
    add_provider(name)
  end
  return lines, rows
end

function M.view(state, popup)
  local lines, rows = layout(state)
  local selected = rows[picker_widget.clamp(popup.cursor, #rows)]
  if selected then lines[selected.line].style = STYLE.cursor_row end
  lines[#lines + 1] = text("", STYLE.status)
  lines[#lines + 1] = text("↑/↓ select · Enter pick · Esc close · type to filter", STYLE.status_dim)
  return {
    title = "── pick a model ──", style = STYLE.popup, width = "60%", height = "60%", gap = 0,
    children = lines,
  }
end

function M.key(kind, state)
  local popup = state.popup
  local _, rows = layout(state)
  if kind == "key.enter" then
    local row = rows[picker_widget.clamp(popup.cursor, #rows)]
    if not row then return state, {} end
    return model_selection.request(with(state, { popup = common.NONE }), row.provider, row.model)
  end

  local cursor, query = picker_widget.moved(kind, popup.cursor, #rows), popup.query
  if not cursor then
    query = picker_widget.typed(kind, query)
    if not query then return nil end
    cursor = 1
  end
  local next_state = with(state, { popup = with(popup, { cursor = cursor, query = query }) })
  local _, shown = layout(next_state)
  local row = shown[cursor]
  -- An empty row above the first line puts line N on row N of the popup, counted from 0.
  return next_state, { row and common.scroll_reveal("popup_model_picker", row.line, row.line + 1) or nil }
end

return M
