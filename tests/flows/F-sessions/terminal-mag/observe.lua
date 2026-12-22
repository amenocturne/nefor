-- Observe the exact row model consumed by the real frontend, without changing it.
local panel = require('frontend.chat.run_panel')
local restore = require('frontend.chat.restore_contract')
local terminal = require('nefor.terminal_mag')
local reopening = os.getenv('NEFOR_FLOW_REOPEN') == '1'
local function observe(state)
  if state.replay_mode or state.resume_loading then return end
  if reopening then
    -- Include expired rows retained by the recent-run picker, not only painted rows.
    for _, run in pairs(state.runs or {}) do
      if run.run_name == 'unfinished-witness' then
        assert(io.open('unexpected-sibling', 'w')):close()
      end
    end
  end
  local rows = panel.row_model(state, tui.now_ms())
  for _, row in ipairs(rows) do
    if row.kind == 'run_header' then
      local run = row.run
      if run.run_name == 'terminal-witness' and run.completed_at_ms then
        -- Expand a disposable copy so the production panel builds widgets for
        -- every group, without changing focus/folds in the running frontend.
        local folds, unfolded_run = {}, {}
        local function expand(groups)
          for _, node in ipairs(groups) do
            folds[node.key] = true
            expand(node.children)
          end
        end
        expand(row.nodes)
        for key, value in pairs(run) do unfolded_run[key] = value end
        unfolded_run.unfolded = folds
        local probe = { runs = { [row.run_id] = unfolded_run } }
        local widgets = panel.panel(probe).child.child.child.children
        local nodes = {}
        for _, group in ipairs(panel.row_model(probe, tui.now_ms())) do
          if group.kind == 'logical_node' then
            local node = group.logical_node
            local parts = widgets[group.visual_start].children
            assert(parts[4].child.content == node.name)
            nodes[#nodes + 1] = {node.path, node.name, group.depth, node.status, parts[5].content}
          end
        end
        if #nodes == 0 then return end -- the run can expire between samples
        local out = assert(io.open('terminal-sidebar.json', 'w'))
        assert(out:write(nefor.json.encode({id = row.run_id, label = run.run_name, status = run.status, count = {row.done, row.total}, nodes = nodes})))
        assert(out:close())
      end
    end
  end
end

local function observe_message(message)
  if not reopening or not message._event_source then return end
  local is_terminal_receipt = message.kind == restore.terminal_mag
  local is_result_fact = message.kind == 'conversation.fact.recorded' and type(message.event) == 'table' and message.event.kind == 'tool_result_recorded'
  if not (is_terminal_receipt or is_result_fact) then return end
  local wire = nefor.json.encode(message)
  if is_terminal_receipt then
    assert(message._event_source == 'frontend' and terminal.valid_rows(message.runs))
    assert(#message.runs == 1 and message.runs[1].run_name == 'terminal-witness')
    assert(not wire:find('runtime-warmup', 1, true) and not wire:find('runtime-output', 1, true))
    assert(io.open('terminal-receipt-observed', 'w')):close()
  end
  if wire:find('terminal-witness-body', 1, true) or wire:find('unfinished-witness-body', 1, true) then
    -- Keep evidence of the separate transcript path without weakening the receipt assertion.
    local marker = is_terminal_receipt and 'unexpected-private-body' or 'existing-transcript-result-body'
    assert(io.open(marker, 'w')):close()
  end
end

return observe, observe_message
