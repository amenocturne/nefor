-- Which messages of the bus the chat shows, and what it gets for each. Who sends them counts:
-- the config of a person can have actors of its own.
local chat = require("nefor.chat_protocol")
local session = require("nefor.session_protocol")
local account_usage = require("nefor.account_usage_protocol")
local conversation = require("nefor.conversation_protocol")
local graph = require("nefor.graph_protocol")
local approval = require("nefor.approval_protocol")
local tool = require("nefor.tool_protocol")
local provider = require("nefor.provider_protocol")
local lead = require("nefor.lead_protocol")

local M = {}

-- Returns a function to call with every decoded message: what the chat gets for it, or
-- nothing when the chat doesn't show it, or not from this sender.
function M.live_routes(providers, gate)
  local shown_from, instead = {}, {}
  local lead_conversation -- the id of the lead's, which it says before anything happens there
  local function allow(check, ...)
    for _, message in ipairs { ... } do shown_from[message.kind] = check end
  end
  local function from(...)
    local senders = {}
    for _, name in ipairs { ... } do senders[name] = true end
    return function(sender) return senders[sender] == true end
  end
  local function from_provider(sender) return providers[sender] == true end

  allow(from("mag-user"), lead.model_in_use)
  allow(from("lead"), lead.ended)
  local from_node = from("mag-llm", "mag-nudges", "mag-compact")
  allow(function(sender, body) return from_node(sender) and body.conversation_id == lead_conversation end,
    conversation.opened, conversation.added, conversation.turn_started, conversation.turn_ended,
    provider.generate, provider.cancel, provider.compact)
  allow(from("nefor-tui"), conversation.rewound)
  -- What the models of other agents say goes to the inspector (inspector_feed.lua), except that
  -- their provider waits before it tries again.
  allow(function(sender, body)
    return from_provider(sender) and (body.conversation_id == lead_conversation or body.event == "retry")
  end, provider.event)

  allow(from("mag"), graph.run_started, graph.nodes_declared, graph.arrival, graph.firing,
    graph.actor_spawned, graph.actor_ready, graph.actor_busy, graph.actor_idle,
    graph.actor_killed, graph.run_complete, graph.run_failed)
  allow(from(gate), tool.registered, tool.mode_changed, tool.advertise_error, chat.instruction_notice)
  allow(from(gate, "mag"), approval.permission_closed)
  allow(from("lead-workflow"), chat.graph_result_appended)
  allow(from("tool-validator"), approval.permission_requested)
  allow(from_provider, chat.models_listed, chat.models_list_failed, chat.auth_status, account_usage.values,
    session.model_selection_failed, chat.toast)
  allow(from("startup"), chat.submitted)
  allow(from("mag-user", "lead-workflow", "core.envelope", "startup", "example-agent"), chat.popup, chat.error_appended)

  instead[tool.advertise_error.kind] = function(body)
    return chat.error_appended { title = "Tool advertisement rejected: " .. body.source, message = body.message }
  end

  return function(message)
    local is_shown = shown_from[message.kind]
    if not is_shown or not is_shown(message.decoded.from, message.body) then return nil end
    if message.kind == lead.model_in_use.kind then lead_conversation = message.body.conversation_id end
    local convert = instead[message.kind]
    if convert then return convert(message.body) end
    return message.body
  end
end

return M
