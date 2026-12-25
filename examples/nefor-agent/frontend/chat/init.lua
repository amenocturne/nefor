-- The chat: what it lets you choose, and how its parts go together. It is one state
-- (state.lua), a function that changes it for every message (controller.lua), and one that
-- draws it (view.lua). To follow a message, start with those.
--
--   keys             keys.lua                     what each does, and the help popup
--                    escape.lua, quit.lua         Esc and stopping, Ctrl+C
--   the prompt       prompt.lua, history.lua, input_history_codec.lua
--                    commands.lua, slash.lua, at_path.lua    what Enter does with it
--                    queued_input.lua             what was sent, and not read yet
--   the conversation conversation.lua             what a change of it does
--   the transcript   entry.lua, entry_list.lua    what is in it
--                    transcript.lua               its changes
--                    entries.lua                  how it is drawn
--                    tool_presentation.lua, raw_selector.lua    tool calls in it
--   workflows        runs.lua                     what is known of each
--                    sidebar.lua, run_panel.lua   the sidebar: its keys, and how it is drawn
--                    inspector_popup.lua, inspector_view.lua    what the inspector shows
--                    inspector_state.lua          and where it is from
--   popups           popups.lua, model_picker.lua, questions.lua, session_picker.lua
--   toasts           toasts.lua
--   the model        model_selection.lua
--   the status line  statusline.lua, context_bar.lua, usage_view.lua
--   opening          opening.lua, opening_messages.lua
--   shared           common.lua, chat_format.lua, clock.lua

local account_usage = require("nefor.account_usage_protocol")
local at_path = require("frontend.chat.at_path")
local commands = require("frontend.chat.commands")
local controller = require("frontend.chat.controller")
local history = require("frontend.chat.history")
local keys = require("frontend.chat.keys")
local opening_screen = require("frontend.chat.opening")
local slash = require("frontend.chat.slash")
local new_state = require("frontend.chat.state").new
local statusline = require("frontend.chat.statusline")
local view = require("frontend.chat.view")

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
  shows_usage = true, -- what the accounts have used, in the status line and with /usage
}

local M = {}

-- `opening` says which session is about to open, if the person already chose one. `given`
-- has the `saved_sessions` to choose from, the `popup` to begin with, the `usage_ids` of the
-- accounts the providers can report about, and the names of the `providers` that were started,
-- { [name] = true }. Without them every provider counts as one.
function M.new(settings, opening, given)
  given = given or {}
  local shows_usage = presentation.shows_usage
  local usage_ids = shows_usage and given.usage_ids or {}

  local function has_provider(name) return not given.providers or given.providers[name] == true end

  local submit = commands.build {
    has_provider = has_provider, usage_ids = usage_ids, saved_sessions = given.saved_sessions, limits = settings.limits,
  }
  local reduce = opening_screen.wrap(controller.build(submit))
  return {
    initial_state = new_state {
      opening = opening,
      popup = given.popup,
      provider = settings.provider,
      model = settings.model,
      reasoning_effort = settings.reasoning_effort,
      prompt_history = history.load(settings.limits.remembered_prompts),
      completion_sources = { slash.completion(shows_usage), at_path.completion(presentation.path_completion) },
    },
    -- Providers may have reported before the session opened, or not at all: ask for what the
    -- status line shows once it has.
    on_open = shows_usage and account_usage.query { usage_ids = usage_ids } or nil,
    update = function(state, message) return reduce(message, state) end,
    view = view.build {
      banner = presentation.welcome_banner_lines,
      pasted_images = settings.pasted_images_folder or nil,
      statusline = function(state) return statusline.view(state, usage_ids, has_provider) end,
      help = function() return keys.help() .. "\n\n" .. slash.help(shows_usage) end,
    },
  }
end

return M
