-- Appended to the disposable flow config only. Inject the same addressed
-- input used by the example agent for lead stop. Escape in a permission popup is
-- a denial; it must not be used as evidence for authored turn cancellation.
local emit = require('core.envelope').emit
local old_turn, question
nefor.bus.on_event('conversation.fact.recorded', function(entry)
  local event = nefor.json.decode(entry.payload).body.event
  if not old_turn and event.kind == 'turn_started' and event.actor_id == 'lead-model' then
    old_turn = event.turn_id
  end
end)
nefor.bus.on_event('chat.tool.popup_request', function(entry)
  local envelope = nefor.json.decode(entry.payload)
  if question or envelope.body.tool ~= 'mag-apply' then return end
  question = envelope.body.id
  emit(nil, { kind = 'chat.interrupt', turn_id = assert(old_turn), drop_queued = true })
end)

nefor.bus.on_event('chat.tool.permission_closed', function(entry)
  local envelope_api = require('core.envelope')
  local env = nefor.json.decode(entry.payload)
  if env.from == 'tool-gate' and env.body.id == question then
    -- Delayed decision control using the same sender and decision as the TUI.
    envelope_api.emit_as('nefor-tui', nil, { kind = 'tool.permission_response', id = question, decision = 'approve' })
  end
end)
