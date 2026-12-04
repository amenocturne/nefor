-- Observe the exact row model consumed by the real frontend, without changing it.
local panel = require('libs.chat.run_panel')
local reopening = os.getenv('NEFOR_FLOW_REOPEN') == '1'
return function(state)
  if state.replay_mode or state.resume_loading then return end
  local rows = panel.row_model(state, tui.now_ms())
  for _, row in ipairs(rows) do
    if row.kind == 'run_header' then
      local run = row.run
      if run.run_name == 'terminal-witness' and run.completed_at_ms then
        local nodes = {}
        for _, node in ipairs(row.nodes) do
          nodes[#nodes + 1] = {node.key, node.status}
        end
        local out = assert(io.open('terminal-sidebar.json', 'w'))
        assert(out:write(nefor.json.encode({id = row.run_id, label = run.run_name, status = run.status, nodes = nodes})))
        assert(out:close())
      elseif reopening and run.run_name == 'unfinished-witness' then
        assert(io.open('unexpected-sibling', 'w')):close()
      end
    end
  end
end
