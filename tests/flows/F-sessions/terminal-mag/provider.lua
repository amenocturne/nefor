if os.getenv('NEFOR_FLOW_REOPEN') == '1' then
  local mock = require('libs.mock-provider')
  local run = assert(os.getenv('NEFOR_WITNESS_RUN'))
  local sibling = assert(os.getenv('NEFOR_WITNESS_SIBLING'))
  mock.serve { respond = function(request)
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
    assert(done.run.nodes[1].id == 'produce' and done.run.nodes[1].status == 'done')
    if #results == 1 then return mock.tool_calls {{ id = 'private-sibling-status', name = 'mag-status', arguments = { run_id = sibling } }} end
    local absent = nefor.json.decode(results[2].content)
    assert(#results == 2 and results[2].name == 'mag-status' and absent.run_id == sibling)
    assert(absent.active == false and absent.status == 'await_run_unknown' and not absent.run)
    assert(io.open('fresh-status-checked', 'w')):close()
    return mock.text('fresh private status checked')
  end }
else
  dofile(os.getenv('NEFOR_DEV_DIR') .. '/engine/tests/agentic_cli_mock_e2e/terminal_mag_provider.lua')
end
