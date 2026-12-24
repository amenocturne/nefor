-- Choosing a model, and the providers to choose from.
--
-- /model, with or without a name, and its picker all ask the same way. Asking is not
-- choosing: the provider has to accept. Until then `state.pending_model_selection` is what
-- was asked for, { provider, model }, and the model in use stays.
--
--   request ──> chat.model.set ──> provider ──> named: take it
--                                          └──> reject: forget it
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

function M.request(state, provider, model)
  return with(state, { pending_model_selection = { provider = provider, model = model } }), {
    common.publish(session_protocol.model_selected { provider = provider, model = model }),
  }
end

-- === The model in use ===

-- What belongs to the model changes with it, so that nothing on screen shows it next to the
-- effort or the context of the last one.
local function use(state, provider, model, effort)
  local window, maximum = defaults_of(state, provider, model)
  local same = provider == state.provider and model == state.model
  return with(state, {
    provider = provider,
    model = model,
    reasoning_effort = effort or NONE,
    max_tokens = window or not same and NONE or nil,
    max_context_tokens = maximum or NONE,
    current_context_tokens = not same and NONE or nil,
    pending_model_selection = NONE,
  })
end

local function use_with_defaults(state, msg)
  local same = msg.provider == state.provider and msg.model == state.model
  local _, _, default = defaults_of(state, msg.provider, msg.model)
  return use(state, msg.provider, msg.model, msg.reasoning_effort or default or same and state.reasoning_effort)
end

local function is_about(asked, msg)
  return asked ~= nil and msg.provider == asked.provider and msg.model == asked.model
end

-- Someone named the model in use. What the person chose counts more than the model of the
-- saved session, and that one more than what a provider starts with.
function M.named(state, msg)
  local asked = state.pending_model_selection
  if msg.selection_origin == "session_history" then
    if asked or state.model_selected_by_user then return state end
    return with(use(state, msg.provider, msg.model, msg.reasoning_effort), { model_from_history = true })
  end
  if msg.selection_origin == "provider_boot" then
    local other = state.provider and msg.provider ~= state.provider
    if other or asked or state.model_from_history or state.model_selected_by_user then return state end
    return use_with_defaults(state, msg)
  end
  -- It answers a request, though maybe not the last one.
  if not is_about(asked, msg) then return state end
  return with(use_with_defaults(state, msg), { model_selected_by_user = true })
end

-- The provider refused a model. Nothing when it wasn't the last one asked for.
function M.reject(state, msg)
  if not is_about(state.pending_model_selection, msg) then return nil end
  return with(state, { pending_model_selection = NONE })
end

-- A provider that is logged out will never answer, so stop waiting for it.
function M.login_changed(state, provider, status)
  local asked = state.pending_model_selection
  local answers = status == "connected" or status == "login_in_progress"
  if answers or not asked or asked.provider ~= provider then return state end
  return with(state, { pending_model_selection = NONE })
end

return M
