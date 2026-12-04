if os.getenv('NEFOR_FLOW_REOPEN') == '1' then
  require('libs.mock-provider').serve { respond = function()
    assert(io.open('unexpected-generation', 'w')):close()
    error('a read-only opening must not generate')
  end }
else
  dofile(os.getenv('NEFOR_DEV_DIR') .. '/engine/tests/agentic_cli_mock_e2e/terminal_mag_provider.lua')
end
