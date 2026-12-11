-- Chat presentation choices for the example frontend. The config owns one
-- reducer and its model per engine; the terminal only displays its view.
local defaults = require("config.defaults")
local usage_ids = defaults.usage_ids
local history = require("libs.chat.history")
local raw_selector = require("libs.chat.raw_selector")
local presentation = {
  -- One centered line per entry. Use {} to hide the welcome banner.
  welcome_banner_lines = {
    "Welcome to the example config!",
    "",
    "This is your average agentic workflow, but nefor can do much more than that.",
    "",
    "Experiment and do whatever you want!",
  },
  path_completion = {
    max_entries = 200, -- maximum candidates per directory, before prefix filtering
    hide_dotfiles = true,
    excluded_names = {
      [".git"] = true, ["node_modules"] = true,
      ["target"] = true, ["__pycache__"] = true,
    },
  },
  inspector_result_timeout_ms = 5000,
  usage = {
    command_ids = { usage_ids.chatgpt, usage_ids.openrouter },
    statusline_ids = { usage_ids.chatgpt, usage_ids.openrouter },
    -- Keep account values across engine replacement, not session totals.
    account_ids = { usage_ids.chatgpt },
  },
}

local function sidebar_fixture_runs()
  if os.getenv("NEFOR_TEST_SIDEBAR_OVERFLOW") ~= "1" then return {} end
  local nodes = {}
  for i = 1, 20 do
    nodes[string.format("fixture-%02d.member", i)] = {
      reasoner = "test-fixture",
      status = "pending",
      started_at_ms = 0,
      finished_at_ms = nil,
      seq = i,
    }
  end
  return {
    ["sidebar-overflow-fixture"] = {
      run_id = "sidebar-overflow-fixture",
      run_name = "sidebar-overflow-fixture",
      principal = "test",
      total_nodes = 20,
      started_at_ms = 0,
      nodes = nodes,
      completed_at_ms = nil,
      status = nil,
      rejected = 0,
      noops = 0,
      actor_seq = 20,
    },
  }
end

local function initial_state(cfg, slash, opening)
  local fixture_runs = sidebar_fixture_runs()
  if os.getenv("NEFOR_TEST_SIDEBAR_OVERFLOW") == "1" and next(fixture_runs) == nil then
    error("sidebar overflow fixture environment was visible but fixture construction failed")
  end
  return {
    inspector_result_timeout_ms = cfg.local_options.inspector_result_timeout_ms or presentation.inspector_result_timeout_ms,
    entries          = {},
    in_flight        = nil,
    pending_graph_results = nil,
    -- The selected conversation is a manager-owned identity. Provider request
    -- and chat handles never cross into presentation state.
    conversation_id = nil,
    conversation_projection = require("libs.chat.conversation_projection").new(),
    input_value      = "",
    show_sidebar     = true,
    -- Pane key focus: "prompt" | "sidebar" (Tab/Shift-Tab cycles). The
    -- prompt widget's `focused` flag derives from this in view.lua.
    focus            = "prompt",
    sidebar_cursor   = 1,
    runs             = fixture_runs,
    sidebar_folds    = {},
    -- TUI-local projection of canonical MAG/capability facts.
    scope_to_run     = {},
    node_previews    = {},
    mag_arrivals     = {},
    capability_owners = {},
    popup            = nil,
    stats            = {},
    current_context_tokens = nil,
    pending          = false,
    turn_started_at  = nil,
    last_turn_duration_ms = nil,
    model            = cfg.default_model,
    provider         = cfg.default_provider,
    mode             = "default",
    reasoning_effort = cfg.default_reasoning_effort,
    max_tokens       = nil,
    gate_mode        = "safe",
    auth             = {},
    usage            = {},
    usage_request_seq = 0,
    expanded_details = false,
    raw_tool_id     = nil,
    raw_selector    = raw_selector.initial(),
    tool_displays   = {},
    completion       = nil,
    last_esc_ms      = nil,
    escape_token     = nil,
    escape_token_seq = 0,
    escape_count     = nil,
    pending_rewind   = nil,
    rewind_notice    = nil,
    last_ctrl_c_ms   = nil,
    exit_token       = nil,
    exit_token_seq   = 0,
    toasts           = {},
    -- Hydrate from <data_root>/input-history so arrow-up in the chat
    -- input recalls submissions from prior nefor processes. Empty on
    -- first run / read failure.
    prompt_history   = history.load(),
    history_cursor   = nil,
    command_completions = slash.completions(),
    session_switch_supported = true,
    pending_session_transition = opening,
  }
end

local M = {}

function M.new(cfg, opening)
  local usage = presentation.usage
  local statusline = require("chat.statusline").build(usage, true, presentation.welcome_banner_lines)
  local slash = require("chat.slash").bind(usage, presentation.path_completion)
  local dispatch = require("libs.chat.dispatch")
  local reduce = require("libs.chat.controller").build {
    manager_preview = true,
    usage_policy = usage,
    handler_groups = {
      dispatch.group("example agent commands", { ["input.submit"] = require("chat.commands").build(slash, usage) }),
    },
  }
  reduce = require("chat.private_switch").wrap(reduce, slash)
  local fixture = require("runtime.fixture")
  reduce = fixture.run("chat-update", reduce)
  local view = require("libs.chat.view").build { statusline = statusline, slash = slash }
  return {
    initial_state = initial_state(cfg, slash, opening),
    update = function(model, event) return reduce(event, model) end,
    view = fixture.run("chat-view", view),
  }
end

return M
