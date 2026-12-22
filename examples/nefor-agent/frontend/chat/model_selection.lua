-- Model selection mechanism: one primitive for every way the surface picks a
-- provider/model pair (the `/model` picker, a qualified `/model <provider>
-- <model>`, or a bare `/model <model>` resolved against the loaded catalogs),
-- and the providers it picks from.
--
-- A selection is a request, not a fact. The surface records the requested pair
-- and the state it would roll back to, emits `chat.model.set`, and only adopts
-- the pair when the owning provider acknowledges it. Acknowledgements are
-- correlated against that pending pair, so an ack for some other pair — a
-- provider hello, a replayed session, a slow answer to a superseded request —
-- cannot move the surface onto a model the user did not select.
--
-- Provider/model/reasoning-default/context-window move together in a single
-- patch: no intermediate state shows the new model against the previous
-- model's reasoning effort or context window.

local session_protocol = require("nefor.session_protocol")
local common = require("frontend.chat.common")
local context_usage = require("nefor.context_usage")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = {}

local function nonempty(value)
  return type(value) == "string" and value ~= ""
end

local function trim(value)
  return (tostring(value or ""):gsub("^%s+", ""):gsub("%s+$", ""))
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

-- What `/model <args>` asks for. Returns one of:
--   { kind = "browse" }                            — open the picker
--   { kind = "select", provider, model }           — an unambiguous pair
--   { kind = "ambiguous", model, providers }       — several catalogs offer it
--   { kind = "unresolved", model, searched }       — no catalog offers it
function M.resolve(args, providers)
  local text = trim(args)
  if text == "" then return { kind = "browse" } end

  local head, rest = text:match("^(%S+)%s+(.+)$")
  if head ~= nil and providers[head] ~= nil then
    -- Qualified selection is the user's own authority: a model id may contain
    -- slashes or any other punctuation, and need not appear in a loaded
    -- catalog (a catalog can be stale, partial, or never requested).
    return { kind = "select", provider = head, model = trim(rest) }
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
  if #owners == 1 then
    return { kind = "select", provider = owners[1], model = text }
  end
  if #owners > 1 then
    return { kind = "ambiguous", model = text, providers = owners }
  end

  return { kind = "unresolved", model = text, searched = searched }
end

function M.ambiguous_message(resolution)
  local lines = {
    "`" .. resolution.model .. "` is offered by more than one provider.",
    "Qualify the provider:",
  }
  for _, provider in ipairs(resolution.providers or {}) do
    lines[#lines + 1] = "  /model " .. provider .. " " .. resolution.model
  end
  return table.concat(lines, "\n")
end

function M.unresolved_message(resolution)
  local lines = { "No loaded catalog offers `" .. resolution.model .. "`." }
  if #(resolution.searched or {}) == 0 then
    lines[#lines + 1] = "No model catalog is loaded yet."
  else
    lines[#lines + 1] = "Searched: " .. table.concat(resolution.searched, ", ")
  end
  lines[#lines + 1] = "Run /model to browse catalogs, or qualify the provider:"
  lines[#lines + 1] = "  /model <provider> " .. resolution.model
  return table.concat(lines, "\n")
end


-- Record the pending pair and the state a failure rolls back to, and emit the
-- request. Both the picker and `/model <args>` go through here, so the two
-- entry points cannot drift apart.
function M.request(state, provider, model)
  if not nonempty(provider) or not nonempty(model) then return state, {} end
  local pending = {
    provider = provider,
    model = model,
    previous = {
      provider = state.provider,
      model = state.model,
      reasoning_effort = state.reasoning_effort,
      max_tokens = state.max_tokens,
      max_context_tokens = state.max_context_tokens,
      current_context_tokens = state.current_context_tokens,
    },
  }
  return shallow_merge(state, { pending_model_selection = pending }), {
    { kind = "send_to", target = "engine",
      body = session_protocol.model_selected { provider = provider, model = model } },
  }
end

local function optional(value)
  if value == nil then return NIL_SENTINEL end
  return value
end

-- One atomic adoption: provider, model, the pair's reasoning default and the
-- pair's context window all move together, and a pair change clears the
-- previous pair's measured context usage.
local function adopt(state, provider, model, effort)
  local pair_changed = provider ~= state.provider or model ~= state.model
  local max_tokens, max_context_tokens = limits(state, provider, model)
  if max_tokens == nil and not pair_changed then max_tokens = state.max_tokens end
  local patch = {
    provider = provider,
    model = model,
    reasoning_effort = optional(effort),
    max_tokens = optional(max_tokens),
    max_context_tokens = optional(max_context_tokens),
    pending_model_selection = NIL_SENTINEL,
  }
  if pair_changed then patch.current_context_tokens = NIL_SENTINEL end
  return shallow_merge(state, patch)
end

local function adopt_with_defaults(state, provider, model, effort)
  effort = effort or select(3, limits(state, provider, model))
  if effort == nil and provider == state.provider and model == state.model then
    effort = state.reasoning_effort
  end
  return adopt(state, provider, model, effort)
end

-- History and boot are initialization sources. Only an acknowledgement of
-- the pending pair makes an explicit choice authoritative for this opening.
function M.acknowledge(state, msg)
  local pending = state.pending_model_selection
  local ack_provider = nonempty(msg.provider) and msg.provider or nil
  local ack_model = nonempty(msg.model) and msg.model or nil
  local effort = nonempty(msg.reasoning_effort) and msg.reasoning_effort or nil

  if msg.selection_origin == "session_history" then
    if msg._event_source ~= "engine" or not nonempty(state.session_id) or msg.session_id ~= state.session_id
        or not nonempty(state.completed_resume_id) or msg.resume_id ~= state.completed_resume_id
        or not ack_provider or not ack_model or state.model_selected_by_user
        or type(pending) == "table" then return state end
    -- The recorded tuple includes the absence of effort.
    return shallow_merge(adopt(state, ack_provider, ack_model, effort), { model_from_history = true })
  end
  -- A provider hello remains useful for a fresh surface. It cannot settle an
  -- explicit selection or overwrite a restored or explicitly selected pair.
  if msg.selection_origin == "provider_boot" and (state.model_from_history or state.model_selected_by_user or type(pending) == "table") then
    return state
  end

  if type(pending) == "table" then
    if ack_provider ~= nil and ack_provider ~= pending.provider then return state end
    if ack_model ~= nil and ack_model ~= pending.model then return state end
    if ack_provider == nil and ack_model == nil then return state end
    return shallow_merge(adopt_with_defaults(state, pending.provider, pending.model, effort),
      { model_selected_by_user = true })
  end

  if state.model_selected_by_user then return state end
  if ack_provider ~= nil and nonempty(state.provider) and ack_provider ~= state.provider then
    return state
  end
  return adopt_with_defaults(state, ack_provider or state.provider, ack_model or state.model,
    effort)
end

-- A provider rejected the pending pair. Restore exactly what the request
-- captured and clear the pending record without creating or releasing
-- explicit selection precedence.
function M.reject(state, msg)
  local pending = state.pending_model_selection
  if type(pending) ~= "table" then return state, false end
  if nonempty(msg.provider) and msg.provider ~= pending.provider then return state, false end
  if nonempty(msg.model) and msg.model ~= pending.model then return state, false end
  local previous = pending.previous or {}
  return shallow_merge(state, {
    provider = optional(previous.provider),
    model = optional(previous.model),
    reasoning_effort = optional(previous.reasoning_effort),
    max_tokens = optional(previous.max_tokens),
    max_context_tokens = optional(previous.max_context_tokens),
    current_context_tokens = optional(previous.current_context_tokens),
    pending_model_selection = NIL_SENTINEL,
  }), true
end

-- The pending provider left the connected state; the selection can never be
-- acknowledged, so roll it back rather than leaving it pending forever.
function M.provider_unavailable(state, provider, status)
  local pending = state.pending_model_selection
  if type(pending) ~= "table" or pending.provider ~= provider then return state, false end
  if status == "connected" or status == "login_in_progress" then return state, false end
  return M.reject(state, { provider = provider, model = pending.model })
end

function M.active(state)
  local pending = state.pending_model_selection
  return {
    provider = state.provider,
    model = state.model,
    pending_provider = type(pending) == "table" and pending.provider or nil,
    pending_model = type(pending) == "table" and pending.model or nil,
  }
end

return M
