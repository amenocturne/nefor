-- What Enter does: run the slash command, or send the text to the lead.

local tool_protocol = require("nefor.tool_protocol")
local account_usage = require("nefor.account_usage_protocol")
local chat_protocol = require("nefor.chat_protocol")
local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local at_path = require("frontend.chat.at_path")
local history = require("frontend.chat.history")
local usage_view = require("frontend.chat.usage_view")
local raw_selector = require("frontend.chat.raw_selector")
local queued_input = require("frontend.chat.queued_input")
local model_selection = require("frontend.chat.model_selection")
local opening = require("frontend.chat.opening")
local slash = require("frontend.chat.slash")
local escape = require("frontend.chat.escape")
local quit = require("frontend.chat.quit")
local with = common.with
local NONE = common.NONE
local publish = common.publish

-- The line was taken: empty the prompt and change what else the command does.
local function taken(state, changes)
  return with(with(state, { input_value = "", completion = NONE }), changes or {})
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

function commands.quit(state) return quit.now(state) end

function commands.stop(state) return escape.stop(taken(state)) end

function commands.help(state) return taken(state, { popup = { variant = "help" } }), {} end

function commands.safe(state) return taken(state), { publish(tool_protocol.set_mode { mode = "safe" }) } end
function commands.auto(state) return taken(state), { publish(tool_protocol.set_mode { mode = "auto" }) } end
function commands.yolo(state) return taken(state), { publish(tool_protocol.set_mode { mode = "yolo" }) } end

function commands.usage(state, _args, options)
  local ids = options.usage_ids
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
      body = usage_view.popup(ids, usage, state.providers),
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
    raw_tool_id = state.raw_tool_id == entry.id and NONE or entry.id,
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
    for _, provider_name in ipairs(common.sorted_keys(state.providers)) do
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
  for _, name in ipairs(common.sorted_keys(state.providers)) do
    awaiting[name] = true
    effects[#effects + 1] = publish(chat_protocol.model_list_requested { provider = name })
  end
  return taken(state, { popup = { variant = "model_picker", query = "", cursor = 1, awaiting = awaiting } }), effects
end

local EFFORTS = { "none", "low", "medium", "high", "xhigh" }

function commands.effort(state, args)
  local usage = "Usage: /effort " .. table.concat(EFFORTS, "|")
  if not args then return warn(state, "/effort", usage) end
  local known = false
  for _, effort in ipairs(EFFORTS) do known = known or effort == args end
  if not known then return warn(state, "/effort", ("There is no effort `%s`.\n%s"):format(args, usage)) end
  return model_selection.request_effort(taken(state), args)
end

-- Its entry shows once the provider is asked, which waits for the end of the turn.
function commands.compact(state, _args, options)
  if not options.has_provider(state.provider) then
    return warn(state, "/compact", ('The provider "%s" isn\'t started here. Choose another one with /model.'):format(state.provider))
  end
  return taken(state, { pending = with(state.pending, { compaction = true }) }),
    { publish(chat_protocol.compaction_requested {}) }
end

function commands.resume(state, args, options)
  if args then return opening.open(state, "resume", args:match("^([%w%-]+)") or args) end
  return taken(state, { popup = options.saved_sessions.picker() }), {}
end

-- === A prompt for the lead ===

local function remember(prompt_history, text, most)
  local kept = { text }
  for i = 1, math.min(#prompt_history, most - 1) do kept[i + 1] = prompt_history[i] end
  history.persist(kept)
  return kept
end

-- The prompt shows at once, before the lead reads it, which names it by its id. While the lead
-- works, what is sent waits together in one entry above the input.
local function send(state, text, limits)
  local submission_id = "chat-local-entry-" .. require("core.envelope").uuid_lite()
  local prompt = at_path.expand(text, limits.mentioned_file_bytes)
  local busy = state.awaiting_answer or state.active_turn_id ~= nil
  local next_state = taken(queued_input.submit(state, { id = submission_id, text = prompt }, busy), {
    prompt_history = remember(state.prompt_history, text, limits.remembered_prompts),
    history_cursor = NONE,
    rewind_notice = NONE,
  })
  if not busy then
    -- An Esc from before this prompt was about something else.
    next_state = with(escape.forget_presses(next_state),
      { awaiting_answer = true, waiting_since = clock.now_ms() })
  end
  return next_state, {
    common.scroll_to_end("transcript"),
    publish(chat_protocol.submitted { text = prompt, submission_id = submission_id }),
  }
end

local M = {}

-- `options` has `has_provider(name)`, whether it was started, the `usage_ids` that /usage shows, the `saved_sessions` of /resume, and the
-- `limits` of config/settings.lua.
function M.build(options)
  return function(msg, state)
    local text = msg.value
    -- With the list of commands open, Enter runs the one under its cursor.
    local list = state.completion
    local chosen = list and list.source.trigger == "/" and list.matches[list.cursor]
    if chosen then text = "/" .. chosen.name end
    if text == "" then return state, {} end

    local name, args = slash.parse(text)
    if not name then return send(state, text, options.limits) end
    if commands[name] then return commands[name](state, args, options) end
    return warn(state, "Unknown slash command", "Unknown command /" .. name .. ". See /help for available commands.")
  end
end

return M
