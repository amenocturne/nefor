-- Use the same prompt-correlated native mock as the integration test. The
-- product TUI, not the mock or a driver, must display the resulting answer.
CASE = "authored-cancel"
PROVIDER_NAME = "mock-plugin"
DIR = assert(os.getenv("NEFOR_FLOW_WORKSPACE"))
-- The terminal shows a provider only once it reports connected, as every
-- provider does; the shared headless mock never reports it.
local on_ready_ok = nefor.on_ready_ok
nefor.on_ready_ok = function(handler)
  on_ready_ok(function()
    handler()
    nefor.emit_raw(PROVIDER_NAME .. ".auth.status", { state = "connected" })
  end)
end
dofile(assert(os.getenv("NEFOR_DEV_DIR")) .. "/engine/tests/compaction_process/provider.lua")
