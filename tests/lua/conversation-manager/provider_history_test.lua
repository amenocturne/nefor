local runtime = require('libs.conversation-manager.runtime')
local sessions = require('nefor.session_protocol')
local provider = require('nefor.provider_protocol')
local json = nefor.json
local sent, delivered = {}, {}
nefor.engine = { now = function() return 't' end,
  send = function(payload) sent[#sent + 1] = json.decode(payload).body end }
local translator = {
  kinds = {},
  inbound = function() end,
  complete = function(request, context)
    return { request_id = request.request_id, messages = context.messages, watermark = context.watermark }
  end,
  deliver = function(body)
    if body.request_id == 'middle' then return nil, { code = 'unavailable', message = 'not admitted' } end
    delivered[#delivered + 1] = body
    return true
  end,
}
local function spec(opts)
  opts.selected_provider = function() return 'p' end
  opts.translator = function() return translator end
  return require('libs.compositors.provider').spawn_spec('p', {'unused'}, opts)
end
local function row(body, from, historical)
  return { origin = 'step', historical = historical,
    payload = json.encode({ type = 'event', from = from, body = body }) }
end
local function control(kind, fields)
  local body = { kind = assert(sessions[kind]).kind, session_id = 's', producer_id = 'producer' }
  for k, v in pairs(fields or {}) do body[k] = v end
  return row(body, 'sessions')
end
local function fact(kind, sequence, fields)
  local event = { kind = kind, sequence = sequence, event_id = 'fact-' .. sequence, conversation_id = 'c' }
  for k, v in pairs(fields or {}) do event[k] = v end
  return { kind = 'conversation.fact.recorded', event = event, session_id = 's' }
end
local function invoke(s, id, watermark)
  s.to_plugin({{ from = 'conversation-manager', body = { kind = provider.generate.kind,
    provider = 'p', model = 'm', request_id = id, conversation_id = 'c', watermark = watermark,
    approval_policy = require('nefor.tool_approval').ReadOnly } }})
end
local seed = {
  row(fact('created', 1, { provenance = { session = 's', purpose = 'lead' } }), 'conversation-manager', true),
  row(fact('message_started', 2, { role = 'user', message_id = 'legacy' }), nil, true),
}
local opening = { from_resume = true, resume_id = 'resume', request_id = 'open' }
local started = control('session_start', opening)
local ended = control('resume_ended', opening)
local failed = control('transition_failed', opening)
local acquisition = control('transition_failed', { operation = 'resume', before_activation = true,
  resume_id = 'resume', request_id = 'open', message = 'acquisition failed' })
assert(runtime.validate_import(seed))
local manager = runtime.build({ read_imported = true, emit = function() end })
local owned = spec({ conversations = require('libs.provider-history').new() })
local shared = spec({ conversations = manager._internals.reader() })
for _, entry in ipairs({ seed[1], seed[2], started, ended }) do
  manager.receive_msg(entry)
  owned.fold_before_egress(entry)
end
owned.fold_before_egress(failed)
owned.fold_before_egress(row(fact('message_started', 3, { role = 'user', message_id = 'not-accepted' })))
invoke(shared, 'legacy', 2)
invoke(owned, 'legacy', 2)
assert(#delivered == 2 and delivered[1].watermark == 2 and delivered[2].watermark == 2,
  'legacy prefix/retirement parity: ' .. json.encode({ delivered = delivered, events = sent }))
assert(require('libs.conversation-manager.domain').equal(delivered[1], delivered[2]), 'senderless legacy row changed the lowered request')

local pending = spec({ conversations = require('libs.provider-history').new() })
for _, entry in ipairs({ seed[1], seed[2], started, acquisition }) do pending.fold_before_egress(entry) end
invoke(pending, 'still-opening', 2)
assert(#delivered == 3, 'a before-activation failure must not retire an active opening')
pending.fold_before_egress(failed)
invoke(pending, 'failed-opening', 2)
assert(#delivered == 3 and sent[#sent].error.code == 'provider_history_unavailable')
assert(sent[#sent].error.message:find('provider_history_opening_failed', 1, true))

local fresh = control('session_start')
local create = row(fact('created', 1, { provenance = { session = 's', purpose = 'lead' } }), 'conversation-manager')
pending = spec({ conversations = require('libs.provider-history').new() })
pending.fold_before_egress(fresh)
pending.fold_before_egress(create)
local bad = fact('message_started', 2, { role = 'user', message_id = 'corrupt' })
bad.image_acceptance = { occurrence = 'missing' }
pending.fold_before_egress(row(bad, 'conversation-manager'))
invoke(pending, 'unresolved-receipt', 1)
assert(#delivered == 3 and sent[#sent].error.code == 'provider_history_unavailable')
assert(sent[#sent].error.message:find('missing_image_occurrence', 1, true))

-- A provider process that speaks JSON lines: its actor folds every broadcast
-- row, saved ones included, passes only live rows on, and publishes what the
-- process writes.
local compositor = require('libs.compositors.provider')
local offered = {}
local lines_translator = {
  kinds = { completion_event = 'p.completion.event' },
  complete = translator.complete,
  deliver = translator.deliver,
  outbound = function(env) return env.body end,
  inbound = function(env) offered[env.body.kind] = (offered[env.body.kind] or 0) + 1 end,
}
local process = compositor.json_lines(assert(compositor.spawn_spec('p', {'unused'}, {
  selected_provider = function() return 'p' end,
  translator = function() return lines_translator end,
  conversations = require('libs.provider-history').new(),
})), function(env) return env.body.request_id ~= 'withheld' end)
assert(process.name == 'p' and process.read_imported and process.from_plugin_lines and not process.to_plugin)
delivered, sent = {}, {}
local function invocation(id, historical, target)
  local entry = row({ kind = provider.generate.kind, provider = 'p', model = 'm', request_id = id,
    conversation_id = 'c', watermark = 1, approval_policy = require('nefor.tool_approval').ReadOnly },
    'conversation-manager', historical)
  entry.target = target
  return entry
end
process.receive_msg(fresh)
process.receive_msg(create)
process.receive_msg(invocation('saved', true))
process.receive_msg(invocation('elsewhere', false, 'other-provider'))
process.receive_msg(invocation('withheld'))
process.receive_msg(row({ kind = 'tool.result.pending', id = 'marker' }, 'basic-tools'))
assert(#delivered == 0, 'saved, withheld, owner-only and other-addressed rows stay off the process')
-- A second start and an end are nobody's to send once the session is open.
process.receive_msg(control('session_start', { session_id = 'other' }))
process.receive_msg(control('session_start', opening))
process.receive_msg(control('session_end'))
process.receive_msg(failed)
process.receive_msg(invocation('live'))
assert(#delivered == 1 and delivered[1].request_id == 'live' and delivered[1].watermark == 1,
  'the folded prefix reaches a live invocation: ' .. json.encode(delivered))
process.receive_msg(invocation('middle'))
assert(#sent == 1 and sent[1].request_id == 'middle' and sent[1].event == 'failed')
assert(sent[1].error.code == 'unavailable' and sent[1].error.message == 'not admitted')
process.from_plugin_lines({ json.encode({ kind = 'p.completion.event', request_id = 'live',
  event = 'completed', result = { text = 'ok' } }) })
local reported = sent[#sent]
assert(reported.kind == provider.event_reported.kind and reported.provider == 'p'
  and reported.request_id == 'live' and reported.event == 'completed', json.encode(sent))
-- The actor's own use of a message doesn't keep it from the translator: a mock
-- provider's script can listen to anything.
offered = {}
for _, body in ipairs({
  { kind = 'conversation.projection.delta', conversation_id = 'c', change = { kind = 'message_started' } },
  { kind = 'tool.action_scope_entered', root = '/r', invocation = { provider = 'p', conversation_id = 'c' } },
  { kind = 'conversation.provider.invoke', provider = 'other', request_id = 'theirs' },
  { kind = 'account_usage.query', usage_ids = {} },
}) do
  process.receive_msg(row(body, 'conversation-manager'))
  assert(offered[body.kind] == 1, body.kind)
end
