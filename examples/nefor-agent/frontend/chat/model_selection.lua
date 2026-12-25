-- Choosing a model, and the providers to choose from.
--
-- /model, with or without a name, and its picker all ask the same way. Asking is not
-- choosing: the provider has to accept, and a turn that runs goes on with the model it has. Until
-- then what was asked for is in `state.pending`: { provider, model, effort }. The screen shows it
-- above the input while a turn runs, next to a /compact that waits for the same.
--
--   request ──> provider ──> the lead, after its turn ──> in_use
--                       └──> reject: forget it
local session_protocol = require("nefor.session_protocol")
local common = require("frontend.chat.common")
local with = common.with
local NONE = common.NONE

local M = {}

-- === Providers ===
--
-- `state.providers[name]` is all the chat knows about a provider: its login `status`, whether
-- it `supports_login`, and what its last list of models said (`models`, and by model
-- `context_windows`, `max_context_windows`, `reasoning_defaults`). When asking for the list
-- failed, `list_error` says why and the last one stays.

function M.update_provider(state, name, changes)
  local provider = with(state.providers[name] or {}, changes)
  return with(state, { providers = with(state.providers, { [name] = provider }) })
end

-- What a model has by itself: how large its context is, how large it can be set to, and its
-- reasoning effort. Each is nothing while it isn't known.
local function defaults_of(state, provider, model)
  local record = state.providers[provider]
  if not record or not record.models or not model then return nil end
  return record.context_windows[model], record.max_context_windows[model], record.reasoning_defaults[model]
end

-- The provider listed its models, all of them.
function M.listed(state, msg)
  local models, efforts = { table.unpack(msg.models) }, {}
  table.sort(models)
  for model, capabilities in pairs(msg.model_capabilities or {}) do
    efforts[model] = capabilities.reasoning and capabilities.reasoning.default
  end
  state = M.update_provider(state, msg.provider, {
    models = models,
    context_windows = msg.context_windows or {},
    max_context_windows = msg.max_context_windows or {},
    reasoning_defaults = efforts,
    list_error = NONE,
  })
  if msg.provider ~= state.provider then return state end
  local window, maximum, effort = defaults_of(state, state.provider, state.model)
  -- A saved session without an effort had none, so it doesn't get the default.
  local needs_effort = not state.reasoning_effort and not state.model_from_history
  return with(state, {
    max_tokens = window or NONE,
    max_context_tokens = maximum or NONE,
    reasoning_effort = needs_effort and effort or nil,
  })
end

-- === Asking for a model ===

local function offers(provider, model)
  for _, offered in ipairs(provider.models or {}) do
    if offered == model then return true end
  end
  return false
end

-- What `/model <args>` asks for:
--   { kind = "browse" }                        nothing: open the picker
--   { kind = "select", provider, model }       one model
--   { kind = "ambiguous", model, providers }   a name several providers offer
--   { kind = "unresolved", model, searched }   a name none of them offers
function M.resolve(args, providers)
  if not args then return { kind = "browse" } end
  local provider, model = args:match("^(%S+)%s+(.+)$")
  -- With both named, the model need not be in a list: lists can be old, or not asked for yet.
  if provider and providers[provider] then return { kind = "select", provider = provider, model = model } end

  local offering, searched = {}, {}
  for _, name in ipairs(common.sorted_keys(providers)) do
    if providers[name].models then searched[#searched + 1] = name end
    if offers(providers[name], args) then offering[#offering + 1] = name end
  end
  if #offering == 1 then return { kind = "select", provider = offering[1], model = args } end
  if #offering > 1 then return { kind = "ambiguous", model = args, providers = offering } end
  return { kind = "unresolved", model = args, searched = searched }
end

function M.ambiguous_message(asked)
  local lines = { "`" .. asked.model .. "` is offered by more than one provider.", "Qualify the provider:" }
  for _, provider in ipairs(asked.providers) do
    lines[#lines + 1] = "  /model " .. provider .. " " .. asked.model
  end
  return table.concat(lines, "\n")
end

function M.unresolved_message(asked)
  local searched = #asked.searched > 0 and "Searched: " .. table.concat(asked.searched, ", ")
    or "No model catalog is loaded yet."
  return table.concat({
    "No loaded catalog offers `" .. asked.model .. "`.",
    searched,
    "Run /model to browse catalogs, or qualify the provider:",
    "  /model <provider> " .. asked.model,
  }, "\n")
end

-- An effort is one of a provider, so with another provider it is forgotten.
function M.request(state, provider, model)
  local before = state.pending.provider or state.provider
  return with(state, { pending = with(state.pending, {
    provider = provider, model = model, effort = provider ~= before and NONE or nil,
  }) }), { common.publish(session_protocol.model_selected { provider = provider, model = model }) }
end

function M.request_effort(state, effort)
  return with(state, { pending = with(state.pending, { effort = effort }) }), {
    common.publish(session_protocol.reasoning_selected {
      effort = effort, provider = state.pending.provider or state.provider,
    }),
  }
end

local NO_MODEL = { provider = NONE, model = NONE }

-- The provider refused a model. Nothing when it wasn't the last one asked for.
function M.reject(state, msg)
  if msg.provider ~= state.pending.provider or msg.model ~= state.pending.model then return nil end
  return with(state, { pending = with(state.pending, NO_MODEL) })
end

-- A provider that is logged out will never answer, so stop waiting for it.
function M.login_changed(state, provider, status)
  local answers = status == "connected" or status == "login_in_progress"
  if answers or state.pending.provider ~= provider then return state end
  return with(state, { pending = with(state.pending, NO_MODEL) })
end

-- What the next turn will have, as the commands that asked for it. Nothing when it is what the
-- lead has already.
function M.pending(state)
  local pending, commands = state.pending, {}
  if pending.model and (pending.model ~= state.model or pending.provider ~= state.provider) then
    commands[1] = "/model " .. pending.provider .. " " .. pending.model
  end
  if pending.effort and pending.effort ~= state.reasoning_effort then
    commands[#commands + 1] = "/effort " .. pending.effort
  end
  return commands
end

-- === The model in use ===

-- The lead says which one it has, once nothing is in its way. What belongs to the model changes
-- with it, so that nothing on screen shows it next to the effort or the context of the last one.
function M.in_use(state, msg)
  local window, maximum, default = defaults_of(state, msg.provider, msg.model)
  local same = msg.provider == state.provider and msg.model == state.model
  -- A saved session without an effort had none, so it doesn't get the default.
  local from_history = same and state.model_from_history
  return with(state, {
    provider = msg.provider,
    model = msg.model,
    reasoning_effort = msg.reasoning_effort or not from_history and default or NONE,
    model_from_history = from_history or NONE,
    max_tokens = window or not same and NONE or nil,
    max_context_tokens = maximum or NONE,
    current_context_tokens = not same and NONE or nil,
    pending = with(state.pending, { provider = NONE, model = NONE, effort = NONE }),
  })
end

return M
