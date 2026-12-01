local loop = assert(require("libs.agentic-loop").new({
  sessions_root = nefor.fs.data_root() .. "/sessions",
  current_session_id = function() return "selection-session" end,
  cancel_workflow_request = function() end,
  tool_gate = "tool-gate", login_message = "Sign in to the configured provider.",
  lead_program = { source_dir = ".", entry = "agentic-loop/lead.mag" },
  provider = "first-provider", model = "first-model", reasoning_effort = "high",
  resolve_model_snapshot = function(selection)
    selection.compaction_policy = { kind = "Disabled" }
    selection.provider_options = { selected = selection.model }
    return selection
  end,
}, true))
_test.set_plugins({ "mag", "conversation-manager", "nefor-tui" })

local function event(origin, body)
  loop.receive_msg({ origin = origin, ts = "2026-05-04T00:00:00Z",
    payload = nefor.json.encode({ type = "event", from = origin, body = body }) })
end

local function sent(kind)
  for _, message in ipairs(_test.calls()) do
    local body = nefor.json.decode(message.payload).body
    if body.kind == kind then return body end
  end
end

-- The graph is already open and idle; admission is not under test here.
local lead = loop._internals.state.lead_program
lead.run_id, lead.binding, lead.scope, lead.occurrence = "lead-run", "binding", "scope", 0
lead.artifact = {}
loop.submit("first prompt")
local root = assert(sent("conversation.fact.append")).fact.conversation_id
event("conversation-manager", { kind = "conversation.projection.delta", conversation_id = root, sequence = 1,
  change = { kind = "conversation_created", conversation = { provenance = {surface = "lead"} } } })
local first = assert(sent("mag.host.input")).packet.value
event("mag", { kind = "mag.host.admitted", in_reply_to = first.value.turn_id, run_id = lead.run_id, ok = true })
assert(first.constructor == "Begin" and first.value.selection.model == "first-model")
assert(first.value.selection.reasoning_effort.value == "high")

_test.calls_clear()
event("nefor-tui", { kind = "chat.model.set", provider = "next-provider", model = "next-model" })
assert(loop.model_snapshot().model == "first-model", "a request is not an acknowledged selection")
event("next-provider", { kind = "chat.model.set_ack", provider = "next-provider", model = "next-model" })
event("nefor-tui", { kind = "chat.reasoning.set", provider = "next-provider", effort = "low" })
event("nefor-tui", { kind = "chat.reasoning.set", provider = "first-provider", effort = "stale" })
assert(loop.model_snapshot().provider == "next-provider" and loop.model_snapshot().reasoning_effort == "low")
local refresh = assert(sent("conversation.context.request"))
event("conversation-manager", { kind = "conversation.context.snapshot", request_id = refresh.request_id,
  found = true, conversation_id = root })
assert(not sent("mag.host.input") and not sent("mag.execute")
  and not sent("conversation.provider.invoke.request"), "selection alone cannot generate or restart the graph")
assert(loop._internals.state.current_turn.turn_id == first.value.turn_id, "selection leaves the active turn alone")

-- Join the existing turn's two terminal notifications, then submit new input.
event("conversation-manager", { kind = "conversation.projection.delta", conversation_id = root, sequence = 2,
  change = { kind = "turn_completed", turn_id = first.value.turn_id, run_id = lead.run_id } })
event("mag", { kind = "mag.host.outcome", run_id = lead.run_id, host_binding = lead.binding,
  session_id = "selection-session", port = "turns", packet = { occurrence = first.value.occurrence,
    value = { constructor = "Settled", value = { constructor = "Ok", value = { text = "answer" } } } } })
local terminal_query = sent("conversation.context.request")
if loop._internals.state.current_turn then
  assert(terminal_query and terminal_query.view == "history")
  event("conversation-manager", { kind = "conversation.context.snapshot", request_id = terminal_query.request_id,
    found = true, conversation_id = root, context = { messages = {} } })
end
_test.calls_clear()
loop.submit("second prompt")
local next_input = assert(sent("mag.host.input"))
local next_turn = next_input.packet.value
assert(next_input.run_id == lead.run_id and not sent("mag.execute"))
assert(next_turn.constructor == "Begin" and next_turn.value.turn_id ~= first.value.turn_id)
assert(next_turn.value.selection.provider == "next-provider" and next_turn.value.selection.model == "next-model")
assert(next_turn.value.selection.reasoning_effort.value == "low")
assert(next_turn.value.selection.provider_options.selected == "next-model")

-- A late admission or transport error for A cannot poison B on this host.
local function failed_input(sender, id, run_id)
  event(sender, { kind = 'ncp.delivery_failed', peer = 'mag', extent = 'none',
    correlations = {{kind = 'mag.host.input', id = id, run_id = run_id}}, message = 'not delivered' })
end
local b = loop._internals.state.current_turn
failed_input('engine', first.value.turn_id, lead.run_id)
failed_input('unrelated', next_input.id, lead.run_id)
failed_input('engine', next_input.id, 'other-opening')
event('mag', { kind = 'mag.host.admitted', ok = false, in_reply_to = first.value.turn_id, run_id = lead.run_id })
assert(loop._internals.state.current_turn == b and not lead.failed)
failed_input('engine', next_input.id, lead.run_id)
assert(loop._internals.state.current_turn == nil and not lead.failed, 'matching transport failure rejects only B')
_test.calls_clear()
loop.submit('retry a command not delivered')
local retry = assert(sent('mag.host.input'))
assert(retry.packet.occurrence == next_input.packet.occurrence and retry.id ~= next_input.id)
