-- The chat: what it lets you choose, and how its parts go together. It is one
-- state, a function that changes it for every message (controller.lua), and one
-- that draws it (view.lua). To follow a message, start with those two.
--
--   the transcript   entry.lua, transcript.lua    what is in it and how it changes
--                    conversation_projection.lua  what the conversation adds to it
--                    entries.lua                  how it is drawn
--                    tool_presentation.lua, raw_selector.lua    tool calls in it
--   the prompt       commands.lua, slash.lua, at_path.lua, history.lua
--                    queued_input.lua             what was sent and not recorded yet
--   workflows        run_panel.lua                the sidebar
--                    preview_state.lua, preview_view.lua, inspector_results.lua
--                                                 the inspector
--   popups           popups.lua, sessions.lua, model_selection.lua
--   keys that stop   exit_controls.lua, workflow_controls.lua
--   the status line  statusline.lua, context_bar.lua, usage_view.lua
--   opening          private_switch.lua, opening_messages.lua

local defaults = require("config.defaults")
local account_usage = require("nefor.account_usage_protocol")
local history = require("frontend.chat.history")
local quota_policy = require("frontend.chat.quota_policy")
local usage_ids = defaults.usage_ids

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
  },
}

local M = {}

-- `opening` says which session is about to open, if the person already chose one.
function M.new(cfg, opening, saved_sessions)
  local usage = presentation.usage
  local statusline = require("frontend.chat.statusline").build(usage, presentation.welcome_banner_lines)
  local slash = require("frontend.chat.slash").bind(usage, presentation.path_completion)
  local controller = require("frontend.chat.controller")
  local reduce = controller.build {
    submit = require("frontend.chat.commands").build(slash, usage, saved_sessions),
  }
  reduce = require("frontend.chat.private_switch").wrap(reduce, slash)
  local view = require("frontend.chat.view").build { statusline = statusline, slash = slash }

  local state = controller.initial_state(opening)
  state.popup = cfg.initial_popup
  state.show_sidebar = true
  state.focus = "prompt"
  state.expanded_details = false
  state.inspector_result_timeout_ms = cfg.local_options.inspector_result_timeout_ms or presentation.inspector_result_timeout_ms
  state.model = cfg.default_model
  state.provider = cfg.default_provider
  state.reasoning_effort = cfg.default_reasoning_effort
  state.gate_mode = "safe"
  -- Recall submissions from previous processes on arrow-up.
  state.prompt_history = history.load()
  state.command_completions = slash.completions()

  return {
    initial_state = state,
    -- Providers may have reported before the session opened, or not at all:
    -- ask for what the status line shows once it has.
    on_open = quota_policy.surfaces_enabled(usage)
      and account_usage.query { usage_ids = usage.statusline_ids } or nil,
    update = function(model, event) return reduce(event, model) end,
    view = view,
  }
end

return M
