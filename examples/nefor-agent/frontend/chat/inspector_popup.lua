-- The inspector: what the actors of a workflow received, produced and did. Space opens it
-- from the sidebar, on one node (`popup.actor_ids` are its actors), on a whole run, or on
-- the last finished run (`popup.completed_archive`).
local tui = require("libs.tui.primitives")
local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local chat_format = require("frontend.chat.chat_format")
local inspector_state = require("frontend.chat.inspector_state")
local inspector_view = require("frontend.chat.inspector_view")
local runs = require("frontend.chat.runs")
local STYLE = common.STYLE
local text = common.text
local with = common.with

local M = {}

-- === Pieces ===

local function actor_heading(actor_id) return text("· " .. actor_id, STYLE.popup) end

local function run_line(run, what)
  return text("run " .. runs.title(run) .. " · " .. what, STYLE.footer, "word")
end

-- An agent is several actors with the same start of the name (`group`); this one asks the
-- model.
local function agent_of(actor_id)
  return actor_id:match("^(.*)%.llm$")
end

local function assignment(state, run_id, group)
  local _, asked = inspector_state.agent_assignment(state, run_id, group)
  return tui.column { children = {
    text("Initial assignment", STYLE.popup),
    text(asked or "Not observed.", asked and STYLE.status or STYLE.status_dim, "word"),
  } }
end

local function result(state, run_id, group, expanded)
  return inspector_view.fact("Result", inspector_state.agent_result(state, run_id, group), expanded)
end

-- === A finished run ===

local IN_DIGEST = { source = true, ["process-exec"] = true, ["shell-script"] = true }

-- What is worth reading first: its sources, its commands, and what each agent was asked and
-- answered. Nothing when it has none of them.
local function digest(state, run)
  local nodes, agents = {}, {}
  for _, actor_id in ipairs(common.sorted_keys(run.nodes)) do
    if IN_DIGEST[inspector_state.factory_kind(run.nodes[actor_id])] then
      nodes[#nodes + 1] = actor_heading(actor_id)
      nodes[#nodes + 1] = inspector_view.node(state, run.run_id, actor_id)
    end
    local group = agent_of(actor_id)
    if group then
      agents[#agents + 1] = assignment(state, run.run_id, group)
      agents[#agents + 1] = result(state, run.run_id, group, false)
    end
  end
  table.move(agents, 1, #agents, #nodes + 1, nodes)
  if #nodes == 0 then return nil end
  return { run_line(run, "completed preview") }, nodes
end

local function details(state, run)
  local children, ids = {}, common.sorted_keys(run.nodes)
  for _, actor_id in ipairs(ids) do
    children[#children + 1] = actor_heading(actor_id)
    children[#children + 1] = inspector_view.node(state, run.run_id, actor_id)
  end
  if #ids == 0 then children[1] = text("No node details were captured.", STYLE.status_dim, "word") end
  return { run_line(run, "completed node details"), text(#ids .. " nodes", STYLE.status, "word") }, children
end

-- === What happens now ===

local function last_activity(at_ms, kind)
  if not at_ms then return text("no activity observed yet", STYLE.status_dim, "word") end
  local ago = chat_format.short_duration_ms(clock.now_ms() - at_ms)
  return text(("last activity %s ago (%s)"):format(ago, kind or "lifecycle"), STYLE.status_dim)
end

local function waits_for(state, run, actor_ids)
  if not inspector_state.waits(run, actor_ids) then return nil end
  local names = {}
  for i, started in ipairs(inspector_state.started_runs(state, run, actor_ids)) do
    names[i] = runs.title(started)
  end
  return #names > 0 and text("waits for " .. table.concat(names, ", "), STYLE.status, "word") or nil
end

-- What was done, with a heading where another actor goes on.
local function chronology(state, run, items, hide_tool_streams)
  local children, last_actor = {}, nil
  for index, item in ipairs(items) do
    local widget = inspector_view.activity(item, state, run.nodes[item.actor_id], index == #items,
      { hide_tool_streams = hide_tool_streams })
    if widget then
      if item.actor_id ~= last_actor then children[#children + 1] = actor_heading(item.actor_id) end
      last_actor = item.actor_id
      children[#children + 1] = widget
    end
  end
  return children
end

-- Everything the actors did, in order. An agent's comes between its assignment and its
-- result, and a single other actor shows all there is about it.
local function activity(state, run, popup)
  local actor_ids = popup.actor_ids or common.sorted_keys(run.nodes)
  local selected, agent = {}, nil
  for _, actor_id in ipairs(actor_ids) do
    selected[actor_id] = true
    if popup.actor_ids and run.nodes[actor_id] then agent = agent or agent_of(actor_id) end
  end
  local members = {}
  for _, actor_id in ipairs(common.sorted_keys(run.nodes)) do
    if selected[actor_id] then members[#members + 1] = actor_id .. "=" .. run.nodes[actor_id].status end
  end
  local items, last_ms, last_kind = inspector_state.merged(state, run.run_id, selected)
  local header = {
    run_line(run, "chronological activity"),
    text(#members .. " members · " .. table.concat(members, " · "), STYLE.status, "word"),
    last_activity(last_ms, last_kind),
    waits_for(state, run, actor_ids),
  }

  if popup.actor_ids and #actor_ids == 1 and not agent and run.nodes[actor_ids[1]] then
    return header, { inspector_view.node(state, run.run_id, actor_ids[1]) }
  end
  local children = chronology(state, run, items, agent ~= nil)
  if agent then
    table.insert(children, 1, assignment(state, run.run_id, agent))
    children[#children + 1] = result(state, run.run_id, agent, state.expanded_details)
  end
  if #children == 0 then children[1] = text("No observed activity yet.", STYLE.status_dim, "word") end
  return header, children
end

-- === The popup ===

function M.view(state, popup)
  -- A newer finished run can take the inspected one off the record.
  local run = state.runs[popup.run_id] or { run_id = popup.run_id, nodes = {} }
  local header, children
  if popup.completed_archive then
    local finished = state.expanded_details and details or digest
    header, children = finished(state, run)
  end
  if not header then header, children = activity(state, run, popup) end
  header[#header + 1] = text(("─"):rep(48), STYLE.footer, "word")

  local subject = popup.node_path and "node · " .. table.concat(popup.node_path, " / ")
    or "run · " .. runs.title(run)
  local hint = "Ctrl+O details · Up/Down PgUp/PgDn Home/End scroll · Esc/Q close"
  return {
    title = "── " .. subject .. " ──", style = STYLE.popup, width = "90%", height = "90%",
    header = tui.column { children = header },
    children = children,
    footer = popup.unseen and text("* unseen output · " .. hint, STYLE.status_warn) or text(hint, STYLE.status_dim),
  }
end

function M.is_open(state)
  return state.popup ~= nil and state.popup.variant == "node_inspector"
end

-- While it is scrolled up (`at_end` is false), its footer says when there is more to see
-- below (`unseen`).

-- The terminal scrolled it.
function M.scrolled(state, at_end)
  local popup = state.popup
  local unseen = not at_end and popup.unseen or false
  if popup.at_end == at_end and popup.unseen == unseen then return state end
  return with(state, { popup = with(popup, { at_end = at_end, unseen = unseen }) })
end

-- An actor received, produced or called something.
function M.output_came(before, state)
  if not M.is_open(state) or state.popup.at_end ~= false then return state end
  local run_id = state.popup.run_id
  if before.runs[run_id] == state.runs[run_id] then return state end
  return with(state, { popup = with(state.popup, { unseen = true }) })
end

function M.key(kind, state)
  if kind == "key.q" or kind == "key.Q" then return with(state, { popup = common.NONE }), {} end
end

return M
