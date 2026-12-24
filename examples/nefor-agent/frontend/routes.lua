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
local loop = require("nefor.agentic_loop_protocol")
local retry_notice = require("frontend.retry_notice")

local M = {}

-- Returns a function to call with every decoded message: what the chat gets for it, or
-- nothing when the chat doesn't show it, or not from this sender.
function M.live_routes(providers, gate)
  local shown_from, instead = {}, {}
  local function allow(check, ...)
    for _, message in ipairs { ... } do shown_from[message.kind] = check end
  end
  local function from(name)
    return function(sender) return sender == name end
  end
  local function from_provider(sender) return providers[sender] == true end
  local function from_loop_or_provider(sender) return sender == "agentic-loop" or from_provider(sender) end

  allow(from("conversation-manager"), conversation.fact_recorded, conversation.rewind_rejected)
  allow(from("mag"), graph.run_started, graph.nodes_declared, graph.arrival, graph.firing,
    graph.diagnostic, graph.actor_spawned, graph.actor_ready, graph.actor_busy, graph.actor_idle,
    graph.actor_killed, graph.modification_rejected, graph.modification_noop, graph.run_complete, graph.run_failed)
  allow(from(gate), tool.registered, tool.mode_changed, tool.advertise_error, chat.instruction_notice)
  allow(function(sender) return sender == gate or sender == "mag" end, approval.permission_closed)
  allow(from("lead-workflow"), chat.graph_result_appended)
  allow(from("tool-validator"), approval.permission_requested)
  -- The loop can refuse a /compact before anything was recorded of it.
  allow(from("agentic-loop"), loop.request_completed, chat.compaction_failed)
  allow(from_provider, chat.models_listed, chat.models_list_failed, chat.auth_status, account_usage.values,
    provider.event_reported)
  allow(from_loop_or_provider, session.model_selection_ack, session.model_selection_failed,
    session.reasoning_selection_ack, chat.toast)
  allow(from("startup"), chat.submitted)
  allow(function(sender)
    return sender == "agentic-loop" or sender == "lead-workflow" or sender == "core.envelope"
      or sender == "startup" or sender == "example-agent"
  end, chat.popup, chat.error_appended)

  instead[tool.advertise_error.kind] = function(body)
    return chat.error_appended {
      title = "Tool advertisement rejected: " .. body.source,
      message = body.message, non_terminal = true,
    }
  end
  -- Of what providers report, only that they wait before they try again.
  instead[provider.event_reported.kind] = function(body)
    return retry_notice.is_shown(body) and retry_notice.toast(body) or nil
  end

  return function(message)
    local is_shown = shown_from[message.kind]
    if not is_shown or not is_shown(message.decoded.from) then return nil end
    local convert = instead[message.kind]
    if convert then return convert(message.body) end
    return message.body
  end
end

return M
