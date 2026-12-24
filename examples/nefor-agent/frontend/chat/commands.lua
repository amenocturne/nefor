-- What Enter does: run the slash command, or send the text to the lead.

local tool_protocol = require("nefor.tool_protocol")
local account_usage = require("nefor.account_usage_protocol")
local chat_protocol = require("nefor.chat_protocol")
local session_protocol = require("nefor.session_protocol")
local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local at_path = require("frontend.chat.at_path")
local history = require("frontend.chat.history")
local transcript = require("frontend.chat.transcript")
local usage_view = require("frontend.chat.usage_view")
local quota_policy = require("frontend.chat.quota_policy")
local Entry = require("frontend.chat.entry")
local raw_selector = require("frontend.chat.raw_selector")
local queued_input = require("frontend.chat.queued_input")
local model_selection = require("frontend.chat.model_selection")
local opening = require("frontend.chat.opening")
local escape = require("frontend.chat.escape")
local quit = require("frontend.chat.quit")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL
local publish = common.publish

-- The line was taken: empty the prompt and change what else the command does.
local function taken(state, patch)
  return shallow_merge(shallow_merge(state, { input_value = "", completion = NIL_SENTINEL }), patch)
end

local function warn(state, title, body)
  return taken(state, { popup = { variant = "warning", title = title, body = body } }), {}
end

-- === Commands ===
--
-- slash.lua lists them for the completion and the help popup. Each gets the
-- state and the text after its name, or nil.

local commands = {}

function commands.new(state) return opening.open(state, "new") end
commands.clear = commands.new

function commands.quit(state) return quit.now(state) end
commands.exit = commands.quit

function commands.stop(state) return escape.stop_turn(taken(state)) end

function commands.help(state) return taken(state, { popup = { variant = "help" } }), {} end

function commands.safe(state) return taken(state), { publish(tool_protocol.set_mode { mode = "safe" }) } end
function commands.auto(state) return taken(state), { publish(tool_protocol.set_mode { mode = "auto" }) } end
function commands.yolo(state) return taken(state), { publish(tool_protocol.set_mode { mode = "yolo" }) } end

function commands.usage(state, _args, options)
  if not quota_policy.surfaces_enabled(options.usage) then return taken(state), {} end
  local ids = options.usage.command_ids or {}
  if #ids == 0 then return warn(state, "/usage", "No configured provider exposes usage.") end
  -- An account that could not be read before is asked again.
  local usage = {}
  for usage_id, value in pairs(state.usage) do
    if value.kind ~= "unknown" then usage[usage_id] = value end
  end
  return taken(state, {
    usage = usage,
    popup = {
      variant = "info",
      title = "usage",
      body = usage_view.popup(ids, usage, state.providers, os.time, os.date),
      usage_ids = ids,
    },
  }), { publish(account_usage.query { usage_ids = ids }) }
end

function commands.raw(state, args)
  if not args then return warn(state, "/raw", "Usage: /raw <number>") end
  local entry = raw_selector.resolve(state.entries, args)
  if not entry then return warn(state, "/raw", "No tool call matching `" .. args .. "`") end
  return taken(state, {
    expanded_details = true,
    raw_tool_id = state.raw_tool_id == entry.id and NIL_SENTINEL or entry.id,
  }), {}
end

local function login_command(name, request)
  return function(state, args)
    if args then
      if not (state.providers[args] or {}).supports_login then
        return warn(state, "/" .. name, "Provider `" .. args .. "` doesn't support " .. name .. ".")
      end
      return taken(state), { publish(request { provider = args }) }
    end
    local providers = {}
    for _, provider_name in ipairs(model_selection.provider_names(state.providers)) do
      local provider = state.providers[provider_name]
      if provider.supports_login and (name == "login" or provider.status == "connected") then
        providers[#providers + 1] = { name = provider_name, state = provider.status }
      end
    end
    return taken(state, { popup = { variant = "login_picker", mode = name, providers = providers, cursor = 1 } }), {}
  end
end
commands.login = login_command("login", chat_protocol.login_requested)
commands.logout = login_command("logout", chat_protocol.logout_requested)

function commands.model(state, args)
  local asked = model_selection.resolve(args, state.providers)
  if asked.kind == "select" then return model_selection.request(taken(state), asked.provider, asked.model) end
  if asked.kind == "ambiguous" then return warn(state, "/model", model_selection.ambiguous_message(asked)) end
  if asked.kind == "unresolved" then return warn(state, "/model", model_selection.unresolved_message(asked)) end
  -- Ask every provider again; the picker waits for each before listing it.
  local awaiting, effects = {}, {}
  for _, name in ipairs(model_selection.provider_names(state.providers)) do
    awaiting[name] = true
    effects[#effects + 1] = publish(chat_protocol.model_list_requested { provider = name })
  end
  return taken(state, { popup = { variant = "model_picker", query = "", cursor = 1, awaiting = awaiting } }), effects
end

function commands.effort(state, args)
  if not args then return warn(state, "/effort", "Usage: /effort low|medium|high|xhigh") end
  return taken(state), {
    publish(session_protocol.reasoning_selected { effort = args, provider = state.provider }),
  }
end
commands.think = commands.effort

-- Its entry shows at once. If the lead loop refuses the request, it names it by
-- this submission id.
function commands.compact(state)
  local submission_id = Entry.next_submission_id()
  return transcript.push_entry(taken(state), Entry.compaction("pending", { trigger = "manual" }, submission_id)), {
    publish(chat_protocol.compaction_requested { trigger = "manual", submission_id = submission_id }),
  }
end

function commands.resume(state, args, options)
  if args then return opening.open(state, "resume", args:match("^([%w%-]+)") or args) end
  return taken(state, { popup = options.saved_sessions.picker() }), {}
end

-- === A prompt for the lead ===

local function remember(prompt_history, text)
  local kept = { text }
  for i = 1, math.min(#prompt_history, history.INPUT_HISTORY_MAX - 1) do kept[i + 1] = prompt_history[i] end
  history.persist(kept)
  return kept
end

-- The prompt shows at once, before the conversation records it. While the lead
-- works, what is sent waits together in one entry above the input.
local function send(state, text)
  local submission_id = Entry.next_submission_id()
  local prompt = at_path.expand(text)
  local busy = state.awaiting_answer or state.in_flight ~= nil
  local next_state = taken(queued_input.submit(state, prompt, busy, submission_id), {
    prompt_history = remember(state.prompt_history, text),
    history_cursor = NIL_SENTINEL,
  })
  if not busy then
    next_state = shallow_merge(next_state, { awaiting_answer = true, turn_started_at = clock.now_ms() })
  end
  return next_state, {
    common.scroll_to_end("transcript"),
    publish(chat_protocol.submitted { text = prompt, submission_id = submission_id }),
  }
end

local M = {}

function M.build(slash, usage, saved_sessions)
  local options = { usage = usage, saved_sessions = saved_sessions }
  return function(msg, state)
    local text = msg.value
    -- With the list of commands open, Enter runs the one under its cursor.
    local list = state.completion
    local chosen = list and list.trigger == "/" and list.matches[list.cursor]
    if chosen then text = "/" .. chosen.name end
    if text == "" or state.rewind_request then return state, {} end

    local name, args = slash.parse(text)
    if not name then return send(state, text) end
    if commands[name] then return commands[name](state, args, options) end
    return warn(state, "Unknown slash command", "Unknown command /" .. name .. ". See /help for available commands.")
  end
end

return M
