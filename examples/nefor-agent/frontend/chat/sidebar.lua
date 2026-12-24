-- The sidebar and the person: showing it, giving it the focus, and what its keys do with the
-- row under its cursor. run_panel.lua draws it.
local picker = require("libs.tui.widget.picker")
local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local prompt = require("frontend.chat.prompt")
local run_panel = require("frontend.chat.run_panel")
local runs = require("frontend.chat.runs")
local toasts = require("frontend.chat.toasts")
local with = common.with

local M = {}

-- The rows, the one under the cursor, and its number. Rows go away when their workflow
-- does, so the cursor may have to be moved to the last one there is.
local function rows_and_cursor(state)
  local rows = run_panel.rows(state, clock.now_ms())
  local cursor = picker.clamp(state.sidebar_cursor, #rows)
  return rows, rows[cursor], cursor
end

-- === Showing it, and the focus ===

function M.toggle(_msg, state)
  local shown = not state.show_sidebar
  -- A hidden sidebar can't keep the focus.
  return with(state, { show_sidebar = shown, focus = shown and state.focus or "prompt" }), {}
end

-- Tab moves the focus between the prompt and the sidebar, unless it completes what is typed
-- or a popup is open.
function M.toggle_focus(msg, state)
  if state.completion then return prompt.take(msg, state) or state, {} end
  if state.popup then return state, {} end
  if state.focus == "sidebar" then return with(state, { focus = "prompt" }), {} end
  if not state.show_sidebar then return state, {} end
  -- The last finished workflow has no row any more, but can still be opened.
  if #rows_and_cursor(state) == 0 and not runs.last_finished(state.runs, clock.now_ms()) then
    return toasts.add(state, { text = "can't focus an empty sidebar", level = "warn", ttl_ms = 2500 }), {}
  end
  return with(state, { focus = "sidebar" }), {}
end

-- === Its keys ===

local function reveal(row)
  return common.scroll_reveal("sidebar", row.first_line, row.end_line)
end

-- The wheel moves the sidebar and not its cursor. The next key goes on from the nearest row
-- in sight, instead of jumping back.
local function row_in_sight(rows, cursor, viewport)
  local top, bottom = viewport.offset, viewport.offset + viewport.height
  if rows[cursor].end_line <= top then
    for i, row in ipairs(rows) do if row.end_line > top then return i end end
  elseif rows[cursor].first_line >= bottom then
    for i = #rows, 1, -1 do if rows[i].first_line < bottom then return i end end
  end
  return cursor
end

local function moved_to(state, rows, cursor, ...)
  cursor = picker.clamp(cursor, #rows)
  local effects = { ... }
  effects[#effects + 1] = reveal(rows[cursor])
  return with(state, { sidebar_cursor = cursor }), effects
end

local function move_line(msg, state)
  local rows, _, cursor = rows_and_cursor(state)
  if #rows == 0 then return state, {} end
  if state.sidebar_viewport then cursor = row_in_sight(rows, cursor, state.sidebar_viewport) end
  return moved_to(state, rows, cursor + (msg.kind == "key.up" and -1 or 1))
end

local function move_page(msg, state)
  local rows, _, cursor = rows_and_cursor(state)
  if #rows == 0 then return state, {} end
  return moved_to(state, rows, cursor + (msg.kind == "key.pageup" and -10 or 10))
end

local function move_to_edge(msg, state)
  local rows = rows_and_cursor(state)
  if #rows == 0 then return state, {} end
  if msg.kind == "key.home" then return moved_to(state, rows, 1, common.scroll_to("sidebar", 0)) end
  return moved_to(state, rows, #rows, common.scroll_to_end("sidebar"))
end

-- What the inspector shows (inspector_popup.lua): one node with everything inside it, a whole
-- run, or the last finished run when there are no rows.
local function inspected(state, row)
  if not row then
    local run_id = runs.last_finished(state.runs, clock.now_ms())
    return run_id and { run_id = run_id, completed_archive = true }
  end
  if not row.node then return { run_id = row.run.run_id } end
  local actor_ids = {}
  for i, member in ipairs(row.node.members) do actor_ids[i] = member.id end
  return { run_id = row.run.run_id, node_path = row.node.path, actor_ids = actor_ids }
end

local function open_inspector(_msg, state)
  local _, row = rows_and_cursor(state)
  local shown = inspected(state, row)
  if not shown then return state, {} end
  return with(state, { popup = with(shown, { variant = "node_inspector" }) }), {}
end

local function fold(_msg, state)
  local _, row = rows_and_cursor(state)
  if not row or not row.node then return state, {} end
  return runs.toggle_fold(state, row.run.run_id, row.node.key), {}
end

local function ask_to_terminate(_msg, state)
  local _, row = rows_and_cursor(state)
  local run = row and row.run
  if not run or run.completed_at_ms then return state, {} end
  -- The lead's run lasts the whole session. Stopping it means stopping its turn.
  local turn_id = run.principal == "lead" and state.active_turn_id or nil
  if run.principal == "lead" and not turn_id then return state, {} end
  return with(state, { popup = {
    variant = "terminate_workflow", scope = "one", run_id = run.run_id, turn_id = turn_id,
    label = run.run_name or run.run_id,
  } }), {}
end

local function ask_to_terminate_all(_msg, state)
  return with(state, { popup = { variant = "terminate_workflow", scope = "all" } }), {}
end

-- A list for keys.lua, which says what is in it.
M.keys = {
  { on = { "key.up", "key.down" }, run = move_line, help = {} },
  { on = { "key.pageup", "key.pagedown" }, run = move_page, help = {} },
  { on = { "key.home", "key.end" }, run = move_to_edge, help = { { "↑/↓ PgUp/PgDn Home/End", "move" } } },
  { on = { "key.space" }, run = open_inspector, help = { { "Space", "view" } } },
  { on = { "key.enter" }, run = fold, help = { { "Enter", "fold" } } },
  { on = { "key.x" }, run = ask_to_terminate, help = {} },
  { on = { "key.X" }, run = ask_to_terminate_all, help = { { "x/X", "terminate one/all" } } },
  -- escape.lua hands the focus back to the prompt.
  { help = { { "Esc", "back" } } },
}

-- Rows come and go while the sidebar has the focus. Keep the cursor on a row, and that row
-- in sight. Adds what the terminal should do to `effects`.
function M.follow(before, state, effects, kind)
  if state.focus ~= "sidebar" then return state end
  local _, row, cursor = rows_and_cursor(state)
  local rows_changed = kind:match("^mag%.") or kind == "key.enter" or before.focus ~= "sidebar"
  if row and rows_changed then effects[#effects + 1] = reveal(row) end
  return cursor == state.sidebar_cursor and state or with(state, { sidebar_cursor = cursor })
end

return M
