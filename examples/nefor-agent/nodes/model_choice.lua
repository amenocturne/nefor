-- Which model the user of the lead has chosen, for the user node (user.lua). That node says
-- when another one can be used. Here is what the user asked for, and what the provider said
-- of it.
--
--   learns[kind](state, message)   what a message changes, also one of a saved session
--   forget(state)                  a session begins, and nothing that was asked before still waits
--   open(node, conversation_id)    the graph runs. The first model is a choice too, so that
--                                  everybody hears which one it is
--   take(node)                     the choice that waits is used from now on. Returns it as
--                                  Options of the graph, and the messages that say so
--
-- `state` is that of the node. These fields are kept here:
--
--   last      the model that each conversation was last asked with
--   asked     { provider, model }, until its provider has answered
--   choice    what the next turn should have, where nothing stands for what is in use:
--             { provider, model, reasoning_effort }
--   model     what is in use, the same three
local chat = require("nefor.chat_protocol")
local chosen_model = require("nodes.chosen_model")
local lead = require("nefor.lead_protocol")
local provider = require("nefor.provider_protocol")
local session = require("nefor.session_protocol")

local M = { learns = {} }

local function model_of(message)
  return { provider = message.provider, model = message.model, reasoning_effort = message.reasoning_effort }
end

M.learns[provider.generate.kind] = function(state, request)
  state.last = state.last or {}
  state.last[request.conversation_id] = model_of(request)
end

M.learns[session.model_selected.kind] = function(state, asked)
  state.asked = { provider = asked.provider, model = asked.model }
end

local function answers(asked, message)
  return asked and message.provider == asked.provider and message.model == asked.model
end

M.learns[session.model_selection_ack.kind] = function(state, accepted)
  if not answers(state.asked, accepted) then return end
  local before, choice = state.choice or {}, model_of(accepted)
  if not choice.reasoning_effort and before.provider == choice.provider then
    choice.reasoning_effort = before.reasoning_effort
  end
  state.asked, state.choice = nil, choice
end

M.learns[session.model_selection_failed.kind] = function(state, refused)
  if answers(state.asked, refused) then state.asked = nil end
end

-- An effort is one of a provider, and means nothing to another.
M.learns[session.reasoning_selected.kind] = function(state, asked)
  local before = state.choice or { provider = asked.provider }
  if before.provider ~= asked.provider then return end
  state.choice = { provider = asked.provider, model = before.model, reasoning_effort = asked.effort }
end

function M.forget(state) state.asked, state.choice = nil, nil end

local function changed(model, choice)
  local same = not choice.provider or choice.provider == model.provider
  return { provider = choice.provider or model.provider, model = choice.model or same and model.model or nil,
    reasoning_effort = choice.reasoning_effort or same and model.reasoning_effort or nil }
end

-- A session that is opened again goes on with the model of its last turn, except for what was
-- chosen when nefor was started.
local function first_model(node, last)
  local configured = model_of(node.context.model_snapshot.profiles.current)
  if not last then return configured end
  local model = changed(last, node.services.chosen_at_start)
  if model.provider ~= last.provider then model.reasoning_effort = configured.reasoning_effort end
  return model
end

function M.open(node, conversation_id)
  local state = node.state
  state.conversation_id = conversation_id
  state.model = first_model(node, state.last and state.last[conversation_id])
  state.choice = state.choice or {}
end

local function in_use(state)
  local model = state.model
  return lead.model_in_use { conversation_id = state.conversation_id, provider = model.provider,
    model = model.model, reasoning_effort = model.reasoning_effort }
end

-- Without the settings of the model there are no Options, and the one before stays in use.
function M.take(node)
  local state = node.state
  local model = changed(state.model, state.choice)
  state.choice = nil
  local settings, problem = node.services.model_settings(model)
  if not settings then
    local why = chat.error_appended { title = "Model unavailable", message = problem }
    return nil, { why, in_use(state) }
  end
  state.model = model
  return chosen_model.options(model, settings.provider_options), { in_use(state) }
end

return M
