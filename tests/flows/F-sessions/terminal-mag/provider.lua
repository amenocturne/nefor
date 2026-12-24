if os.getenv('NEFOR_FLOW_REOPEN') == '1' then
  local mock = require('libs.mock-provider')
  local run = assert(os.getenv('NEFOR_WITNESS_RUN'))
  local sibling = assert(os.getenv('NEFOR_WITNESS_SIBLING'))
  return { respond = function(request)
    local prompt, results, restored = nil, {}, false
    for _, message in ipairs(request.messages) do
      if message.role == 'user' then prompt, results = message.content, {} end
      if message.role == 'assistant' and message.content == 'terminal witness queried' then restored = true end
      if message.role == 'tool' then results[#results + 1] = message end
    end
    if prompt ~= 'Query reopened workflow status' then
      assert(io.open('unexpected-generation', 'w')):close()
      error('only an explicit fresh turn may generate')
    end
    assert(restored)
    if #results == 0 then return mock.tool_calls {{ id = 'private-terminal-status', name = 'mag-status', arguments = { run_id = run } }} end
    local done = nefor.json.decode(results[1].content)
    assert(results[1].name == 'mag-status' and done.run_id == run and done.active == false)
    assert(done.run.run_name == 'terminal-witness' and done.run.terminal_status == 'completed')
    local logical = done.run.logical_nodes
    assert(#logical == 3 and not done.run.nodes and not done.run.result and not done.run.error)
    assert(table.concat(logical[1].path, '/') == 'workflow-label' and logical[1].status == 'done' and logical[1].display_count == 2)
    assert(table.concat(logical[2].path, '/') == 'workflow-label/prepare-label' and logical[2].status == 'done' and logical[2].display_count == 2)
    assert(table.concat(logical[3].path, '/') == 'workflow-label/publish-label' and logical[3].status == 'done' and logical[3].display_count == 1)
    if #results == 1 then return mock.tool_calls {{ id = 'private-sibling-status', name = 'mag-status', arguments = { run_id = sibling } }} end
    local absent = nefor.json.decode(results[2].content)
    assert(#results == 2 and results[2].name == 'mag-status' and absent.run_id == sibling)
    assert(absent.active == false and absent.status == 'run_unknown' and not absent.run)
    assert(io.open('fresh-status-checked', 'w')):close()
    return mock.text('fresh private status checked')
  end }
else
  return dofile(os.getenv('NEFOR_DEV_DIR') .. '/examples/nefor-agent/tests/agentic_cli_mock_e2e/terminal_mag_provider.lua')
end
