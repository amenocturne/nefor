-- Use the same prompt-correlated native mock as the integration test. The
-- product TUI, not the mock or a driver, must display the resulting answer.
CASE = "authored-cancel"
PROVIDER_NAME = "mock-plugin"
DIR = assert(os.getenv("NEFOR_FLOW_WORKSPACE"))
dofile(assert(os.getenv("NEFOR_DEV_DIR")) .. "/engine/tests/compaction_process/provider.lua")
