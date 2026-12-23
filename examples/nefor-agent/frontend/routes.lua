-- Which bus messages the chat shows, by who sends them, and what it receives
-- for each.
local chat = require("nefor.chat_protocol")
local session = require("nefor.session_protocol")
local account_usage = require("nefor.account_usage_protocol")
local conversation = require("nefor.conversation_protocol")
local graph = require("nefor.graph_protocol")
local approval = require("nefor.approval_protocol")
local tool = require("nefor.tool_protocol")
local provider = require("nefor.provider_protocol")
local loop = require("nefor.agentic_loop_protocol")
local replay = require("libs.sessions.replay")
local retry_notice = require("frontend.retry_notice")

local M = {}
local function identity(body) return body end

-- Returns two tables by message kind: whether the chat shows one from this
-- sender, and what it gets for it.
function M.live_routes(providers, gate)
  local sources, display = {}, { [session.session_start.kind] = identity }
  local function allow(check, ...)
    for i = 1, select("#", ...) do
      local kind = select(i, ...).kind
      sources[kind] = check
      display[kind] = identity
    end
  end
  local function from(name)
    return function(source) return source == name end
  end
  local function from_provider(source) return providers[source] == true end
  local function loop_or_provider(source) return source == "agentic-loop" or from_provider(source) end
  allow(from("conversation-manager"), conversation.active_changed, conversation.fact_recorded,
    conversation.projection_delta, conversation.rewind_rejected)
  allow(from("mag"), graph.run_started, graph.nodes_declared, graph.arrival, graph.firing,
    graph.diagnostic, graph.actor_spawned, graph.actor_ready, graph.actor_busy, graph.actor_idle,
    graph.actor_killed, graph.modification_rejected, graph.modification_noop, graph.run_complete, graph.run_failed)
  allow(from(gate), tool.registered, tool.mode_changed, tool.advertise_error)
  display[tool.advertise_error.kind] = function(body)
    return chat.error_appended {
      title = "Tool advertisement rejected: " .. body.source,
      message = body.message, non_terminal = true,
    }
  end
  allow(function(source) return source == gate or source == "mag" end, approval.permission_closed)
  allow(from(gate), chat.instruction_notice)
  allow(from("lead-workflow"), chat.graph_result_appended)
  allow(from("tool-validator"), approval.permission_requested)
  allow(from("agentic-loop"), loop.request_completed)
  -- The loop refused a /compact before anything was recorded of it.
  allow(from("agentic-loop"), chat.compaction_failed)
  allow(from_provider, chat.models_listed, chat.models_list_failed, chat.auth_status, account_usage.values)
  sources[provider.event_reported.kind] = function(source, body, entry)
    return from_provider(source) and body.provider == source
      and replay.original_broadcast_step(entry) and retry_notice.eligible(body)
  end
  display[provider.event_reported.kind] = retry_notice.toast
  allow(loop_or_provider, session.model_selection_ack, session.model_selection_failed,
    session.reasoning_selection_ack, chat.toast)
  allow(from("startup"), chat.submitted)
  allow(function(source)
    return source == "agentic-loop" or source == "lead-workflow" or source == "core.envelope"
      or source == "startup" or source == "example-agent"
  end, chat.popup, chat.error_appended)
  return sources, display
end

return M
