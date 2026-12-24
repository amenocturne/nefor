-- The same provider as in the test of the compaction process. The terminal has to show the
-- answer that comes in the end.
CASE = "authored-cancel"
DIR = assert(os.getenv("NEFOR_FLOW_WORKSPACE"))
return dofile(assert(os.getenv("NEFOR_DEV_DIR")) .. "/engine/tests/compaction_process/provider.lua")
