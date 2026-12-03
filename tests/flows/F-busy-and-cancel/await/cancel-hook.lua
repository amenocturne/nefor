local emit = require('core.envelope').emit
local old_turn, cancelled
nefor.bus.on_event('conversation.fact.recorded', function(entry)
  local event = nefor.json.decode(entry.payload).body.event
  if not old_turn and event.kind == 'turn_started' and event.actor_id == 'lead-model' then old_turn = event.turn_id end
end)
nefor.bus.on_event('lead-workflow.tool.invoke', function(entry)
  local env = nefor.json.decode(entry.payload)
  if cancelled or env.from ~= 'tool-gate' or env.body.name ~= 'mag-await' then return end
  cancelled = true
  emit(nil, { kind = 'chat.interrupt', turn_id = assert(old_turn), drop_queued = true })
end)
