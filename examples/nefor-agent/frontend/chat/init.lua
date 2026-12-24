-- The chat: what it lets you choose, and how its parts go together. It is one state
-- (state.lua), a function that changes it for every message (controller.lua), and one that
-- draws it (view.lua). To follow a message, start with those.
--
--   keys             keys.lua                     what each does, and the help popup
--                    escape.lua, quit.lua         Esc and stopping, Ctrl+C
--   the prompt       prompt.lua, history.lua, input_history_codec.lua
--                    commands.lua, slash.lua, at_path.lua    what Enter does with it
--                    queued_input.lua             what was sent, and not recorded yet
--   the conversation conversation.lua             what a change of it does
--                    conversations.lua            the chat's own copy of them all
--   the transcript   entry.lua, transcript.lua    what is in it, and its changes
--                    entries.lua                  how it is drawn
--                    tool_presentation.lua, raw_selector.lua    tool calls in it
--   workflows        runs.lua                     what is known of each
--                    sidebar.lua, run_panel.lua   the sidebar: its keys, and how it is drawn
--                    inspector_popup.lua, inspector_view.lua    what the inspector shows
--                    inspector_state.lua          and where it is from
--   popups           popups.lua, model_picker.lua, questions.lua, session_picker.lua
--   toasts           toasts.lua
--   the model        model_selection.lua
--   the status line  statusline.lua, context_bar.lua, usage_view.lua, quota_policy.lua
--   opening          opening.lua, opening_messages.lua
--   shared           common.lua, chat_format.lua, clock.lua

local account_usage = require("nefor.account_usage_protocol")
local history = require("frontend.chat.history")
local quota_policy = require("frontend.chat.quota_policy")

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
  quota = nil, -- "none" hides what an account has used, in the status line and /usage
}

local M = {}

-- `opening` says which session is about to open, if the person already chose one. `given`
-- has the `saved_sessions` to choose from, the `popup` to begin with, and the `usage_ids`
-- of the accounts the providers can report about.
function M.new(settings, opening, given)
  given = given or {}
  local ids = given.usage_ids or {}
  local usage = { command_ids = ids, statusline_ids = ids, quota = presentation.quota }
  local slash = require("frontend.chat.slash").bind(usage, presentation.path_completion)
  local submit = require("frontend.chat.commands").build(slash, usage, given.saved_sessions)
  local reduce = require("frontend.chat.controller").build(submit)
  reduce = require("frontend.chat.opening").wrap(reduce)
  local view = require("frontend.chat.view").build {
    banner = presentation.welcome_banner_lines,
    statusline = require("frontend.chat.statusline").build(usage),
    help = function() return require("frontend.chat.keys").help() .. "\n\n" .. slash.help() end,
  }

  local initial = require("frontend.chat.state").new {
    opening = opening,
    popup = given.popup,
    provider = settings.provider,
    model = settings.model,
    reasoning_effort = settings.reasoning_effort,
    prompt_history = history.load(),
    completion_sources = slash.completions(),
  }

  return {
    initial_state = initial,
    -- Providers may have reported before the session opened, or not at all:
    -- ask for what the status line shows once it has.
    on_open = quota_policy.surfaces_enabled(usage)
      and account_usage.query { usage_ids = usage.statusline_ids } or nil,
    update = function(state, message) return reduce(message, state) end,
    view = view,
  }
end

return M
