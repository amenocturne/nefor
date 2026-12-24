-- Popup views. One popup is open at a time: `state.popup.variant` names it and
-- its other fields are its data. Each function in `views` draws one variant
-- inside the same frame: a bordered box with a title and a scrollable body.

local tui = require("libs.tui.primitives")
local picker_widget = require("libs.tui.widget.picker")
local popup_widget = require("libs.tui.widget.popup")
local common  = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local chat_format = require("frontend.chat.chat_format")
local sessions = require("frontend.chat.session_picker")
local inspector_state = require("frontend.chat.inspector_state")
local inspector_view  = require("frontend.chat.inspector_view")
local run_panel     = require("frontend.chat.run_panel")
local model_selection = require("frontend.chat.model_selection")

local STYLE         = common.STYLE
local MARKDOWN_THEME = common.MARKDOWN_THEME
local CURSOR_ROW_STYLE = common.CURSOR_ROW_STYLE
local compact       = common.compact

local M = {}
local views = {}

-- Where scroll keys go while a popup of this variant is open.
function M.scroll_key(variant)
  return "popup_" .. variant
end

local function text(content, style, wrap)
  return tui.text { content = content, style = style, wrap = wrap }
end

local function frame(popup, spec)
  return popup_widget.view({
    open         = true,
    title        = spec.title,
    title_style  = spec.style,
    border_style = spec.style,
    width        = spec.width,
    height       = spec.height,
    scroll_key   = M.scroll_key(popup.variant),
    header       = spec.header,
    child        = tui.column { gap = spec.gap or 1, children = spec.children },
    footer       = spec.footer,
  })
end

-- === Messages and questions ===

function views.help(_state, popup, help_text)
  return frame(popup, {
    title = "── help ──", style = STYLE.popup_user, width = "60%", height = "60%",
    children = { text(help_text()), text("(Esc / Q / Enter to close)", STYLE.status_dim) },
  })
end

local MESSAGE = {
  info    = { glyph = "ℹ", style = STYLE.popup_info },
  warning = { glyph = "⚠", style = STYLE.popup_warn },
  error   = { glyph = "✕", style = STYLE.popup_danger },
}

local function message(_state, popup)
  local look = MESSAGE[popup.variant]
  return frame(popup, {
    title = string.format(" %s %s %s ", popup.variant, look.glyph, popup.title or ""),
    style = look.style, width = "60%", height = "50%",
    children = compact {
      tui.markdown { source = popup.body or "", theme = MARKDOWN_THEME, wrap = "word" },
      popup.source and text("from: " .. popup.source, STYLE.footer) or nil,
      text("Esc / Q to close", STYLE.status_dim),
    },
  })
end
views.info, views.warning, views.error = message, message, message

function views.tool_permission(_state, popup)
  return frame(popup, {
    title = " permission requested · " .. popup.tool, style = STYLE.popup_warn,
    width = "60%", height = "50%",
    children = { text(popup.body), text("[A]pprove   [D]eny   (Esc = deny)", STYLE.status_warn) },
  })
end

function views.terminate_workflow(_state, popup)
  local all = popup.scope == "all"
  return frame(popup, {
    title = all and " terminate ALL workflows " or " terminate workflow ", style = STYLE.popup_danger,
    width = "60%", height = "35%",
    children = {
      text(all and "Terminate every active MAG workflow, including the lead?"
        or "Terminate " .. popup.label .. "?"),
      text("Enter / Y confirm · Esc / N cancel", STYLE.status_warn),
    },
  })
end

-- === Pickers ===

local function picker(popup, spec)
  return frame(popup, {
    title = spec.title, style = STYLE.popup_user, width = spec.width, height = spec.height,
    children = {
      picker_widget.view({
        state        = { cursor = popup.cursor },
        entries      = function() return spec.rows end,
        format_entry = spec.format,
        cursor_style = CURSOR_ROW_STYLE,
        row_style    = STYLE.status,
        show_search  = false,
        empty_style  = STYLE.status_dim,
        empty_text   = spec.empty_text,
        cap          = 12,
      }),
      text(spec.hint, STYLE.status_dim, "none"),
    },
  })
end

function views.rewind_picker(_state, popup)
  return picker(popup, {
    title = "── rewind to a prompt ──", width = "75%", height = "65%",
    rows = popup.prompts,
    format = function(row) return sessions.clip_preview(row.text, 72) end,
    empty_text = "No user prompts are available on this path.",
    hint = "↑/↓ select · Space rewind and edit · Esc cancel",
  })
end

function views.session_picker(_state, popup)
  return picker(popup, {
    title = "── resume a session ──", width = "70%", height = "60%",
    rows = popup.sessions,
    format = function(row)
      return string.format("%-12s  %s", sessions.format_started_at(row.started_at),
        sessions.clip_preview(row.preview, 50))
    end,
    empty_text = "No saved sessions found.\nSessions live at " .. tostring(popup.root),
    hint = "↑/↓ select · Enter resume · Esc cancel",
  })
end

local LOGIN_TAG = {
  connected = "[connected]", login_required = "[log in]", login_in_progress = "[logging in]", error = "[error]",
}

-- `popup.mode` is "login" or "logout".
function views.login_picker(_state, popup)
  local name_width = 0
  for _, row in ipairs(popup.providers) do name_width = math.min(20, math.max(name_width, #row.name)) end
  local logout = popup.mode == "logout"
  return picker(popup, {
    title = logout and "── log out from provider ──" or "── log in to provider ──", width = "50%", height = "40%",
    rows = popup.providers,
    format = function(row)
      return string.format("%-" .. name_width .. "s  %s", row.name,
        LOGIN_TAG[row.state] or "[" .. tostring(row.state) .. "]")
    end,
    empty_text = logout and "No connected providers to log out from." or "No providers registered yet.",
    hint = "↑/↓ select · Enter " .. (logout and "logout" or "login") .. " · Esc cancel",
  })
end

-- === Model picker ===
--
-- Models are grouped by provider, under a header with its login state:
--
--   <provider>  [connected]
--     model-a
--     model-b
--
-- The tag repeats what the color says, for terminals without color.

local MODEL_TAG = {
  connected = "[connected]", login_required = "[disconnected]", login_in_progress = "[logging in]",
  error = "[disconnected]",
}

-- Every line of the list in order, and the rows the cursor can reach. A row
-- keeps where its line is painted, so the popup can scroll to it. The body's
-- one-line padding puts line N on screen row N, counting from zero.
function M.model_picker_lines(state)
  local popup, active = state.popup, model_selection.active(state)
  local query = popup.query:lower()
  local lines, rows = {}, {}
  local function line(content, style, wrap) lines[#lines + 1] = text(content, style, wrap or "none") end

  line("search: " .. popup.query, STYLE.status)
  line(string.rep("─", 40), STYLE.footer)
  local names = model_selection.provider_names(state.providers)
  if #names == 0 then line("No providers registered.", STYLE.status_dim, "word") end
  for index, name in ipairs(names) do
    if index > 1 then line("", STYLE.status) end
    local provider, waiting = state.providers[name], popup.awaiting[name]
    local connected = provider.status == "connected"
    line(name .. "  " .. (MODEL_TAG[provider.status] or "[" .. (provider.status or "unknown") .. "]"),
      connected and STYLE.status_ok or STYLE.status_danger)
    -- One line, like every other: the rows below count on it.
    local failure = not waiting and provider.list_error
    if failure then line("  couldn't load the list: " .. failure:gsub("%s+", " "), STYLE.status_danger) end
    local before = #rows
    for _, model in ipairs(not waiting and provider.models or {}) do
      if model:lower():find(query, 1, true) then
        -- The same pair the statusline shows, and one still to be acknowledged.
        local marker = "  "
        if name == active.pending_provider and model == active.pending_model then marker = "◌ "
        elseif name == active.provider and model == active.model then marker = "● " end
        line(marker .. model, STYLE.status)
        rows[#rows + 1] = { provider = name, model = model, visual_start = #lines, visual_end = #lines + 1 }
      end
    end
    if #rows == before and not (failure and connected and query == "") then
      line(provider.status == "login_in_progress" and "  (completing login…)"
        or not connected and "  (log in to load models)"
        or waiting and "  (loading…)"
        or query ~= "" and "  (no matches)"
        or "  (no models)", STYLE.status_dim)
    end
  end
  return lines, rows
end

function views.model_picker(state, popup)
  local lines, rows = M.model_picker_lines(state)
  local selected = rows[picker_widget.clamp_cursor(popup.cursor, #rows)]
  if selected then lines[selected.visual_start].style = CURSOR_ROW_STYLE end
  lines[#lines + 1] = text("", STYLE.status, "none")
  lines[#lines + 1] = text("↑/↓ select · Enter pick · Esc close · type to filter", STYLE.status_dim, "none")
  return frame(popup, {
    title = "── pick a model ──", style = STYLE.popup_user, width = "60%", height = "60%", gap = 0,
    children = lines,
  })
end

-- === Workflow inspector ===
--
-- Opened from the sidebar on one node (`actor_ids` are its actors), on a whole
-- run, or on the last completed run (`completed_archive`).

local function actor_heading(actor_id) return text("· " .. actor_id, STYLE.popup_user, "none") end

local function last_activity(last_ms, last_kind)
  if not last_ms then return text("no activity observed yet", STYLE.status_dim) end
  return text("last activity " .. chat_format.short_duration_ms(clock.now_ms() - last_ms)
    .. " ago (" .. (last_kind or "lifecycle") .. ")", STYLE.status_dim, "none")
end

-- What an agent was asked, or nil when `group` is not an agent.
local function assignment_widget(state, run_id, group)
  local is_agent, assignment = inspector_state.agent_assignment(state, run_id, group)
  if not is_agent then return nil end
  return tui.column { gap = 0, children = {
    text("Initial assignment", STYLE.popup_user, "none"),
    text(assignment or "Not observed.", assignment and STYLE.status or STYLE.status_dim, "word"),
  } }
end

local function result_widget(state, run_id, group, expanded)
  return inspector_view.fact("Result", inspector_state.agent_result(state, run_id, group), expanded)
end

local function sorted_keys(map)
  local keys = {}
  for key in pairs(map) do keys[#keys + 1] = key end
  table.sort(keys)
  return keys
end

-- The parts of a completed run worth reading first: its sources, its commands
-- and what each agent was asked and answered. Nil when it has none of them.
local DIGEST = { source = true, ["process-exec"] = true, ["shell-script"] = true }

local function completed_digest(state, run, refs)
  local nodes, agents = {}, {}
  for _, actor_id in ipairs(sorted_keys(run.nodes)) do
    if DIGEST[inspector_state.factory_kind(run.nodes[actor_id])] then
      nodes[#nodes + 1] = actor_heading(actor_id)
      nodes[#nodes + 1] = inspector_view.node(state, run.run_id, actor_id, refs)
    end
    local group = actor_id:match("^(.*)%.llm$")
    if group then
      agents[#agents + 1] = assignment_widget(state, run.run_id, group)
      agents[#agents + 1] = result_widget(state, run.run_id, group, false)
    end
  end
  for _, widget in ipairs(agents) do nodes[#nodes + 1] = widget end
  if #nodes == 0 then return nil end
  return { text("run " .. run_panel.run_title(run) .. " · completed preview", STYLE.footer) }, nodes
end

local function completed_details(state, run, refs)
  local children, ids = {}, sorted_keys(run.nodes)
  for _, actor_id in ipairs(ids) do
    children[#children + 1] = actor_heading(actor_id)
    children[#children + 1] = inspector_view.node(state, run.run_id, actor_id, refs)
  end
  if #ids == 0 then children[1] = text("No node details were captured.", STYLE.status_dim) end
  return { text("run " .. run_panel.run_title(run) .. " · completed node details", STYLE.footer),
    text(#ids .. " nodes", STYLE.status) }, children
end

-- Everything the selected actors did, in order. An agent is framed by its
-- assignment and its result; a single other actor shows its full details.
local function activity(state, run, popup, refs)
  local selected, agent
  if popup.actor_ids then
    selected = {}
    for _, actor_id in ipairs(popup.actor_ids) do
      selected[actor_id] = true
      if run.nodes[actor_id] then agent = agent or actor_id:match("^(.*)%.llm$") end
    end
  end
  local items, last_ms, last_kind = inspector_state.merged(state, run.run_id, selected)
  local members = {}
  for _, actor_id in ipairs(sorted_keys(run.nodes)) do
    if not selected or selected[actor_id] then
      members[#members + 1] = actor_id .. "=" .. run.nodes[actor_id].status
    end
  end
  local header = {
    text("run " .. run_panel.run_title(run) .. " · chronological activity", STYLE.footer),
    text(#members .. " members · " .. table.concat(members, " · "), STYLE.status, "word"),
    last_activity(last_ms, last_kind),
  }
  local actor_ids = popup.actor_ids or sorted_keys(run.nodes)
  if inspector_state.waits(run, actor_ids) then
    local names = {}
    for i, started in ipairs(inspector_state.started_runs(state, run, actor_ids)) do names[i] = run_panel.run_title(started) end
    if #names > 0 then header[#header + 1] = text("waits for " .. table.concat(names, ", "), STYLE.status, "word") end
  end

  local only = popup.actor_ids and #popup.actor_ids == 1 and popup.actor_ids[1]
  if only and not agent and run.nodes[only] then
    return header, { inspector_view.node(state, run.run_id, only, refs) }
  end
  local children, last_actor = { agent and assignment_widget(state, run.run_id, agent) }, nil
  for index, item in ipairs(items) do
    local widget = inspector_view.activity(item, state, run.nodes[item.actor_id], index == #items,
      { hide_tool_streams = agent ~= nil }, refs)
    if widget then
      if item.actor_id ~= last_actor then children[#children + 1] = actor_heading(item.actor_id) end
      last_actor = item.actor_id
      children[#children + 1] = widget
    end
  end
  if agent then children[#children + 1] = result_widget(state, run.run_id, agent, state.expanded_details) end
  if #children == 0 then children[1] = text("No observed activity yet.", STYLE.status_dim) end
  return header, children
end

-- Also returns the tool results it shows, for inspector_results to fetch.
function views.node_inspector(state, popup)
  -- A newer completed run can take the inspected one off the record.
  local run = state.runs[popup.run_id] or { run_id = popup.run_id, nodes = {} }
  local refs, header, children = {}, nil, nil
  if popup.completed_archive then
    if state.expanded_details then header, children = completed_details(state, run, refs)
    else header, children = completed_digest(state, run, refs) end
  end
  if not header then header, children = activity(state, run, popup, refs) end
  header[#header + 1] = text(string.rep("─", 48), STYLE.footer)
  return frame(popup, {
    title = "── " .. (popup.node_path and "node · " .. table.concat(popup.node_path, " / ")
      or "run · " .. run_panel.run_title(run)) .. " ──",
    style = STYLE.popup_user, width = "90%", height = "90%",
    header = tui.column { gap = 0, children = header },
    children = children,
    footer = text((popup.unseen and "* unseen output · " or "")
      .. "Ctrl+O details · Up/Down PgUp/PgDn Home/End scroll · Esc/Q close",
      popup.unseen and STYLE.status_warn or STYLE.status_dim, "none"),
  }), refs
end

-- `help_text` returns the text of the help popup.
function M.view(state, help_text)
  local popup = state.popup
  if popup then return views[popup.variant](state, popup, help_text) end
end

return M
