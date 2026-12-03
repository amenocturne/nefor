-- Appended to the disposable flow config only. Inject the same addressed
-- input used by the starter for lead stop. Escape in a permission popup is
-- a denial; it must not be used as evidence for authored turn cancellation.
local emit = require('core.envelope').emit
local old_turn, question
nefor.bus.on_event('conversation.fact.recorded', function(entry)
  local event = nefor.json.decode(entry.payload).body.event
  if not old_turn and event.kind == 'turn_started' and event.actor_id == 'lead-model' then
    old_turn = event.turn_id
  elseif question and event.kind == 'turn_interrupted' and event.turn_id == old_turn then
    emit(nil, { kind = 'tool.permission_response', id = question, allowed = true, decision = 'allow' })
  end
end)
nefor.bus.on_event('chat.tool.popup_request', function(entry)
  local envelope = nefor.json.decode(entry.payload)
  if question or envelope.body.tool ~= 'mag-apply' then return end
  question = envelope.body.id
  emit(nil, { kind = 'chat.interrupt', turn_id = assert(old_turn), drop_queued = true })
end)
