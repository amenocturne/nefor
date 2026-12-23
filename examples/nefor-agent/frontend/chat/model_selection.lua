-- Choosing a model, and the providers to choose from.
--
-- /model, with or without a name, and its picker all ask the same way. Asking is
-- not choosing: the provider has to accept. Until then the state keeps what was
-- asked for, and what to go back to if the provider refuses.
--
--   request ──> chat.model.set ──> provider ──> acknowledge: adopt it
--                                          └──> reject: go back
--
-- A provider also names a model when it starts, and the lead loop when it opens
-- a saved session. Neither may replace what the person chose.

local session_protocol = require("nefor.session_protocol")
local common = require("frontend.chat.common")
local context_usage = require("nefor.context_usage")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL
local publish = common.publish

local M = {}

local function nonempty(value)
  return type(value) == "string" and value ~= ""
end

-- === Providers ===
--
-- `state.providers[name]` is all the screen knows about a provider: its login
-- `status`, whether it `supports_login`, and what its last model listing said
-- (`models`, `context_windows`, `max_context_windows`, `reasoning_defaults`).
-- When the latest listing failed, `list_error` says why and the last one stays.

function M.update_provider(state, name, patch)
  local record = shallow_merge(state.providers[name], patch)
  return shallow_merge(state, { providers = shallow_merge(state.providers, { [name] = record }) })
end

function M.provider_names(providers)
  local names = {}
  for name in pairs(providers) do names[#names + 1] = name end
  table.sort(names)
  return names
end

local function valid_windows(windows)
  local out = {}
  for model, size in pairs(windows or {}) do
    if context_usage.integer(size) and size > 0 then out[model] = size end
  end
  return out
end

-- The context window, the largest one offered and the default reasoning effort
-- of a model, each nil while unknown.
local function limits(state, provider, model)
  local record = state.providers[provider]
  if not record or not record.models or not model then return nil end
  local window, maximum = record.context_windows[model], record.max_context_windows[model]
  if window and maximum and maximum < window then maximum = nil end
  return window, maximum, record.reasoning_defaults[model]
end

-- A listing is complete, so it replaces the provider's previous one.
function M.listed(state, msg)
  local models, defaults = {}, {}
  for index, model in ipairs(msg.models or {}) do models[index] = model end
  table.sort(models)
  for model, capabilities in pairs(msg.model_capabilities or {}) do
    defaults[model] = capabilities.reasoning and capabilities.reasoning.default
  end
  state = M.update_provider(state, msg.provider, {
    models = models,
    context_windows = valid_windows(msg.context_windows),
    max_context_windows = valid_windows(msg.max_context_windows),
    reasoning_defaults = defaults,
    list_error = NIL_SENTINEL,
  })
  if msg.provider ~= state.provider then return state end
  local window, maximum, effort = limits(state, state.provider, state.model)
  return shallow_merge(state, {
    max_tokens = window or NIL_SENTINEL,
    max_context_tokens = maximum or NIL_SENTINEL,
    -- A restored selection's nil is not an uninitialized default.
    reasoning_effort = not state.model_from_history and not state.reasoning_effort and effort or nil,
  })
end

-- === Asking for a model ===

-- What `/model <args>` asks for:
--   { kind = "browse" }                        nothing: open the picker
--   { kind = "select", provider, model }       one model
--   { kind = "ambiguous", model, providers }   a name several providers offer
--   { kind = "unresolved", model, searched }   a name none of them offers
function M.resolve(args, providers)
  local text = (args or ""):match("^%s*(.-)%s*$")
  if text == "" then return { kind = "browse" } end

  local head, rest = text:match("^(%S+)%s+(.+)$")
  if head and providers[head] then
    -- The person named both, so the model need not be in a list: lists can be
    -- old, or not asked for yet.
    return { kind = "select", provider = head, model = rest }
  end

  local owners, searched = {}, {}
  for _, name in ipairs(M.provider_names(providers)) do
    local models = providers[name].models
    if models then searched[#searched + 1] = name end
    for _, model in ipairs(models or {}) do
      if model == text then
        owners[#owners + 1] = name
        break
      end
    end
  end
  if #owners == 1 then return { kind = "select", provider = owners[1], model = text } end
  if #owners > 1 then return { kind = "ambiguous", model = text, providers = owners } end
  return { kind = "unresolved", model = text, searched = searched }
end

function M.ambiguous_message(resolution)
  local lines = {
    "`" .. resolution.model .. "` is offered by more than one provider.",
    "Qualify the provider:",
  }
  for _, provider in ipairs(resolution.providers) do
    lines[#lines + 1] = "  /model " .. provider .. " " .. resolution.model
  end
  return table.concat(lines, "\n")
end

function M.unresolved_message(resolution)
  local lines = { "No loaded catalog offers `" .. resolution.model .. "`." }
  if #resolution.searched == 0 then
    lines[#lines + 1] = "No model catalog is loaded yet."
  else
    lines[#lines + 1] = "Searched: " .. table.concat(resolution.searched, ", ")
  end
  lines[#lines + 1] = "Run /model to browse catalogs, or qualify the provider:"
  lines[#lines + 1] = "  /model <provider> " .. resolution.model
  return table.concat(lines, "\n")
end

-- What belongs to a model, and comes back when the provider refuses another.
local OF_MODEL = {
  "provider", "model", "reasoning_effort", "max_tokens", "max_context_tokens", "current_context_tokens",
}

function M.request(state, provider, model)
  if not nonempty(provider) or not nonempty(model) then return state, {} end
  local asked = { provider = provider, model = model, previous = {} }
  for _, field in ipairs(OF_MODEL) do asked.previous[field] = state[field] end
  return shallow_merge(state, { pending_model_selection = asked }), {
    publish(session_protocol.model_selected { provider = provider, model = model }),
  }
end

-- === The answer ===

-- Everything that belongs to the model changes at once, so that nothing on
-- screen shows it next to the last one's effort or context window.
local function adopt(state, provider, model, effort)
  local changed = provider ~= state.provider or model ~= state.model
  local window, maximum = limits(state, provider, model)
  state = shallow_merge(state, {
    provider = provider,
    model = model,
    reasoning_effort = effort or NIL_SENTINEL,
    max_tokens = window or not changed and state.max_tokens or NIL_SENTINEL,
    max_context_tokens = maximum or NIL_SENTINEL,
    pending_model_selection = NIL_SENTINEL,
  })
  return changed and shallow_merge(state, { current_context_tokens = NIL_SENTINEL }) or state
end

local function adopt_with_defaults(state, provider, model, effort)
  effort = effort or select(3, limits(state, provider, model))
  if effort == nil and provider == state.provider and model == state.model then
    effort = state.reasoning_effort
  end
  return adopt(state, provider, model, effort)
end

-- Someone named a model as the current one. Whether that counts depends on who:
--   "session_history"  the lead loop, for the saved session that was just opened
--   "provider_boot"    a provider that has started
--   nothing            an answer to a request, or a provider's own change
function M.acknowledge(state, msg)
  local asked = state.pending_model_selection
  local provider = nonempty(msg.provider) and msg.provider or nil
  local model = nonempty(msg.model) and msg.model or nil
  local effort = nonempty(msg.reasoning_effort) and msg.reasoning_effort or nil

  if msg.selection_origin == "session_history" then
    local for_this_session = msg._event_source == "agentic-loop" and nonempty(state.completed_resume_id)
      and msg.session_id == state.session_id and msg.resume_id == state.completed_resume_id
    if not for_this_session or not provider or not model or asked or state.model_selected_by_user then return state end
    -- A session saved without an effort had none, so no default is put in.
    return shallow_merge(adopt(state, provider, model, effort), { model_from_history = true })
  end
  if msg.selection_origin == "provider_boot" and (asked or state.model_from_history or state.model_selected_by_user) then
    return state
  end

  if asked then
    -- An answer names the provider, the model or both. One that names another is
    -- for an earlier request.
    if not provider and not model then return state end
    if (provider or asked.provider) ~= asked.provider or (model or asked.model) ~= asked.model then return state end
    return shallow_merge(adopt_with_defaults(state, asked.provider, asked.model, effort),
      { model_selected_by_user = true })
  end

  if state.model_selected_by_user then return state end
  if provider and nonempty(state.provider) and provider ~= state.provider then return state end
  return adopt_with_defaults(state, provider or state.provider, model or state.model, effort)
end

-- The provider refused. Go back to the model from before. Says whether this was
-- about the model that was asked for.
function M.reject(state, msg)
  local asked = state.pending_model_selection
  if not asked then return state, false end
  if nonempty(msg.provider) and msg.provider ~= asked.provider then return state, false end
  if nonempty(msg.model) and msg.model ~= asked.model then return state, false end
  local patch = { pending_model_selection = NIL_SENTINEL }
  for _, field in ipairs(OF_MODEL) do
    patch[field] = asked.previous[field]
    if patch[field] == nil then patch[field] = NIL_SENTINEL end
  end
  return shallow_merge(state, patch), true
end

-- A provider that is logged out will never answer.
function M.provider_unavailable(state, provider, status)
  local asked = state.pending_model_selection
  if not asked or asked.provider ~= provider then return state, false end
  if status == "connected" or status == "login_in_progress" then return state, false end
  return M.reject(state, { provider = provider, model = asked.model })
end

-- The current model and the one asked for, for the picker.
function M.active(state)
  local asked = state.pending_model_selection or {}
  return { provider = state.provider, model = state.model, pending_provider = asked.provider, pending_model = asked.model }
end

return M
