-- Private chat routes mirror the stock producers and consumers. A `send_to`
-- effect is published like `emit`: a broadcast step.
local chat = require("nefor.chat_protocol")
local session = require("nefor.session_protocol")
local account_usage = require("nefor.account_usage_protocol")
local conversation = require("nefor.conversation_protocol")
local graph = require("nefor.graph_protocol")
local approval = require("nefor.approval_protocol")
local tool = require("nefor.tool_protocol")
local provider = require("nefor.provider_protocol")
local actor = require("nefor.actor_protocol")
local loop = require("nefor.agentic_loop_protocol")
local replay = require("libs.sessions.replay")
local retry_notice = require("frontend.retry_notice")

local M = {}
local function identity(body) return body end

function M.live_routes(providers, gate)
  local sources, display = {}, {
    [session.session_start.kind] = identity,
    [session.session_end.kind] = identity,
  }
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
  local function engine_or_provider(source) return source == "engine" or from_provider(source) end
  allow(from("conversation-manager"), conversation.active_changed, conversation.fact_recorded,
    conversation.projection_delta, conversation.snapshot,
    conversation.rewind_rejected)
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
  allow(from("engine"), chat.instruction_notice, chat.graph_result_appended,
    approval.permission_requested, actor.handler_failed, loop.request_completed)
  -- The loop's refusal of a /compact it never forwarded (targeted, live only:
  -- the fold drops historical rows and cold open does not stage it).
  allow(from("engine"), chat.compaction_failed)
  allow(from_provider, chat.models_listed, chat.auth_status, provider.context_usage, account_usage.values)
  sources[provider.event_reported.kind] = function(source, body, entry)
    return from_provider(source) and body.provider == source
      and replay.original_broadcast_step(entry) and retry_notice.eligible(body)
  end
  display[provider.event_reported.kind] = retry_notice.toast
  allow(engine_or_provider, session.model_selection_ack, session.model_selection_failed,
    session.reasoning_selection_ack, chat.toast)
  allow(from("startup"), chat.submitted)
  allow(function(source) return source == "engine" or source == "startup" or source == "example-agent" end,
    chat.popup, chat.error_appended)
  return sources, display
end

return M
