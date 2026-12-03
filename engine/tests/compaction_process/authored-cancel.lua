-- Real MAG host + manager + provider. Only the native provider is mocked.
local actor = require('core.actor')
local emit = require('core.envelope').emit_as
local mag = require('nefor.graph_protocol')
local events, request = {}, nil
local booted, started = false, false
local fresh_answer, fresh_settled
local function absent() return { present = false, value = '' } end
local function host(outer, occurrence, tag, value)
  emit('test-driver', nil, mag.host_input { id = outer, run_id = 'authored-host', session_id = 'authored-session',
    host_binding = 'fixture-binding', port = 'person', packet = { occurrence = occurrence,
      value = { constructor = tag, value = value } } })
end
local function begin(turn, occurrence, text)
  host(turn, occurrence, 'Begin', { turn_id = turn, occurrence = occurrence,
    messages = {{ content = text, submission_ids = nefor.json.mark_array({}), input_cause = absent(),
      delivery_id = absent(), authored_prompt = { present = true, value = text } }},
    selection = { provider = 'gpt', model = 'gpt-test', reasoning_effort = absent(), provider_options = {} } })
end
local function save(reason, answer)
  local f = assert(io.open(DIR .. '/result.json', 'w'))
  assert(f:write(nefor.json.encode { cancelled_request = request, events = events, reason = reason, answer = answer })); assert(f:close())
  if answer then print(answer) end
  nefor.engine.shutdown { code = 0, reason = reason, grace_ms = 1000 }
end
local function maybe_save_fresh()
  -- Host outcome and manager acceptance travel on separate paths. Keep the
  -- native fixture alive until both have arrived, in either order.
  if fresh_settled and fresh_answer then save('fresh answer', fresh_answer) end
end
actor.spawn { name = 'test-driver', receive_msg = function(entry)
  local env = nefor.json.decode(entry.payload)
  local b = env.body
  if type(b) ~= 'table' then return end
  events[#events + 1] = b
  local f = assert(io.open(DIR .. '/trace.jsonl', 'a')); assert(f:write(nefor.json.encode(b), '\n')); assert(f:close())
  if b.kind == 'mag.hello' and not booted then
    booted = true
    emit('test-driver', nil, { kind = 'conversation.fact.append', fact = { kind = 'created',
      event_id = 'authored-conversation-created', conversation_id = 'authored-conversation',
      provenance = { surface = 'lead', provider = 'gpt', model = 'gpt-test' } } })
  elseif b.kind == 'conversation.fact.recorded' and b.event.event_id == 'authored-conversation-created' then
    emit('test-driver', nil, { kind = 'mag.load', id = 'load', source_dir = DIR, entry = 'program.mag',
      module_roots = { ROOT .. '/mag/lib', ROOT .. '/examples/nefor-agent/mag/lib' } })
  elseif b.kind == 'mag.loaded' then
    local selection = { provider = 'gpt', model = 'gpt-test', compaction_policy = { soft_percent = 60, step_percent = 10, hard_percent = 90 } }
    emit('test-driver', nil, { kind = 'mag.execute', id = 'authored-host', run_id = 'authored-host', run_name = 'authored-host',
      session_id = 'authored-session', conversation_id = 'authored-conversation', host_binding = 'fixture-binding',
      principal = 'lead', artifact = b.artifact, model_snapshot = { provider = selection.provider,
        model = selection.model, compaction_policy = selection.compaction_policy, profiles = { current = selection } } })
  elseif b.kind == 'mag.run_started' and b.run_id == 'authored-host' and not started then
    started = true; begin('seed-turn', 1, 'Seed measured occupancy')
  elseif b.kind == 'conversation.context.compact.accepted' and not request then
    request = b.request_id
    host('stop-held', 3, 'Cancel', { turn_id = 'held-turn', reason = 'explicit fixture cancel' })
  elseif b.kind == 'conversation.fact.recorded' then
    local event = b.event
    if event.kind == 'turn_completed' and event.turn_id == 'seed-turn' then
      begin('held-turn', 2, 'Hold the automatic hard compaction')
    elseif event.kind == 'turn_interrupted' and event.turn_id == 'held-turn' then
      begin('fresh-turn', 4, 'Human input after cancelling automatic compaction')
    elseif event.kind == 'turn_completed' and event.turn_id == 'fresh-turn' then
      fresh_settled = true; maybe_save_fresh()
    elseif event.kind == 'turn_failed' then save(event.kind) end
  elseif b.kind == 'mag.host.outcome' and b.packet.occurrence == 4 then
    local outcome = b.packet.value
    if outcome.constructor == 'Settled' and outcome.value.constructor == 'Ok' then
      fresh_answer = outcome.value.value; maybe_save_fresh()
    else save('unexpected fresh outcome') end
  elseif b.kind == 'mag.error' or b.kind == 'mag.run_result' then save(b.kind) end
end }
