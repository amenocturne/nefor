local loop = assert(require("libs.agentic-loop").new({
  sessions_root = nefor.fs.data_root() .. "/sessions",
  current_session_id = function() return "selection-session" end,
  cancel_workflow_request = function() end,
  login_message = "Sign in to the configured provider.",
  lead_program = { source_dir = ".", entry = "agentic-loop/lead.mag" },
  provider = "first-provider", model = "first-model", reasoning_effort = "high",
  resolve_model_snapshot = function(selection)
    selection.compaction_policy = { kind = "Disabled" }
    selection.provider_options = { selected = selection.model }
    return selection
  end,
}))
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

loop.submit("first prompt")
local root = assert(sent("conversation.fact.append")).fact.conversation_id
event("mag", { kind = "mag.loaded", in_reply_to = assert(sent("mag.load")).id, hash = "sha256:test" })
local lead = assert(sent("mag.execute"))
event("mag", { kind = "mag.run_started", run_id = lead.run_id })
local first_input = assert(sent("mag.host.input"))
local first = first_input.packet.value
assert(first.constructor == "Begin" and first.value.selection.model == "first-model")
assert(first.value.selection.reasoning_effort.value == "high")

_test.calls_clear()
event("nefor-tui", { kind = "chat.model.set", provider = "next-provider", model = "next-model" })
assert(loop.model_snapshot().model == "first-model", "a request is not an acknowledged selection")
event("next-provider", { kind = "chat.model.set_ack", provider = "next-provider", model = "next-model" })
event("nefor-tui", { kind = "chat.reasoning.set", provider = "next-provider", effort = "low" })
event("nefor-tui", { kind = "chat.reasoning.set", provider = "first-provider", effort = "stale" })
assert(loop.model_snapshot().provider == "next-provider" and loop.model_snapshot().reasoning_effort == "low")
assert(not sent("mag.host.input") and not sent("mag.execute")
  and not sent("conversation.provider.invoke.request"), "selection alone cannot generate or restart the graph")

-- The turn that runs keeps its model. The next one has the new one.
event("conversation-manager", { kind = "conversation.projection.delta", conversation_id = root, sequence = 2,
  change = { kind = "turn_completed", turn_id = first.value.turn_id, run_id = lead.run_id } })
event("mag", { kind = "mag.host.outcome", run_id = lead.run_id, port = "turns",
  packet = { occurrence = first.value.occurrence,
    value = { constructor = "Settled", value = { constructor = "Ok", value = "answer" } } } })
_test.calls_clear()
loop.submit("second prompt")
local next_input = assert(sent("mag.host.input"))
local next_turn = next_input.packet.value
assert(next_input.run_id == lead.run_id and not sent("mag.execute"))
assert(next_turn.constructor == "Begin" and next_turn.value.turn_id ~= first.value.turn_id)
assert(next_turn.value.selection.provider == "next-provider" and next_turn.value.selection.model == "next-model")
assert(next_turn.value.selection.reasoning_effort.value == "low")
assert(next_turn.value.selection.provider_options.selected == "next-model")

-- An answer to the first Begin says nothing about the second.
_test.calls_clear()
event("mag", { kind = "mag.host.rejected", in_reply_to = first_input.id, run_id = lead.run_id })
assert(#_test.calls() == 0)
event("mag", { kind = "mag.host.rejected", in_reply_to = next_input.id, run_id = lead.run_id })
assert(sent("agentic_loop.request_completed").status == "error", "matching rejection rejects only the second turn")
_test.calls_clear()
loop.submit("retry a command not delivered")
local retry = assert(sent("mag.host.input"))
assert(retry.packet.occurrence == next_input.packet.occurrence and retry.id ~= next_input.id)
