---@meta
-- Globals that Rust test harnesses and fixtures inject before a Lua test or
-- fixture runs. Editor declarations only; never loaded at runtime.

---@class nefor.TestHarness
---@field calls fun(): table[]
---@field calls_clear fun()
---@field bus_log fun(): table[]
---@field bus_log_clear fun()
---@field fire_bus fun(...: any)
---@field set_plugins fun(names: string[])
_test = {}

---@type string
_repo_root = nil
---@type string
_example_dir = nil
---@type string
_mag_checkout = nil
---@type string
_scratch = nil
---@type table
_delivered_log = nil

-- Per-fixture values the launching test substitutes into the script.
ROOT = nil
BIN = nil
MAG = nil
MODE = nil
OWNED = nil
LOCAL_HISTORY = nil
ENDPOINT = nil
COMPATIBLE = nil
TRACE = nil
PROVIDER_BINARY = nil
FIXTURE_ROUTING = nil
RESUME_ANSWERS = nil
REAL_CLASSIFIER = nil
FAKE_CLASSIFIER = nil
ROLE_FIXTURE = nil
READ_ONLY_TEST_WORKSPACE = nil
TOOL_FIXTURES = nil
REPO_ROOT = nil
