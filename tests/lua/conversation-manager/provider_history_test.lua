local runtime = require('libs.conversation-manager.runtime')
local sessions = require('nefor.session_protocol')
local provider = require('nefor.provider_protocol')
local json = nefor.json
local sent, delivered = {}, {}
nefor.engine = { now = function() return 't' end,
  send = function(payload) sent[#sent + 1] = json.decode(payload).body end }
local function cannot_compact() return { kind = 'unsupported' } end
local translator = {
  kinds = {},
  compaction_capability = cannot_compact,
  inbound = function() end,
  complete = function(request, context)
    return { request_id = request.request_id, messages = context.messages, watermark = context.watermark }
  end,
}
local function send(value)
  local body = value.body
  if body.request_id == 'middle' then return nil, { code = 'unavailable', message = 'not admitted' } end
  delivered[#delivered + 1] = body
  return true
end
local function spec(opts)
  opts.selected_provider = function() return 'p' end
  opts.translator = function() return translator end
  local target = require('libs.compositors.translated-provider').spawn_spec('p', {'unused'}, opts)
  target.send = send
  return target
end
local function row(body, from)
  return { origin = 'step',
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
  row(fact('created', 1, { provenance = { session = 's', purpose = 'lead' } }), 'conversation-manager'),
  row(fact('message_started', 2, { role = 'user', message_id = 'legacy' })),
}
assert(runtime.validate_import(seed))
local manager = runtime.build({ emit = function() end })
local owned = spec({ conversations = require('libs.provider-history').new() })
local shared = spec({ conversations = manager._internals.reader() })
manager.read_old(seed, #seed)
owned.read_old(seed, #seed)
owned.read(row(fact('message_started', 3, { role = 'user', message_id = 'not-accepted' })))
invoke(shared, 'legacy', 2)
invoke(owned, 'legacy', 2)
assert(#delivered == 2 and delivered[1].watermark == 2 and delivered[2].watermark == 2,
  'legacy prefix/retirement parity: ' .. json.encode({ delivered = delivered, events = sent }))
assert(require('libs.conversation-manager.domain').equal(delivered[1], delivered[2]), 'senderless legacy row changed the lowered request')

local fresh = control('session_start')
local create = row(fact('created', 1, { provenance = { session = 's', purpose = 'lead' } }), 'conversation-manager')
local pending = spec({ conversations = require('libs.provider-history').new() })
pending.read(fresh)
pending.read(create)
local bad = fact('message_started', 2, { role = 'user', message_id = 'corrupt' })
bad.image_acceptance = { occurrence = 'missing' }
pending.read(row(bad, 'conversation-manager'))
invoke(pending, 'unresolved-receipt', 1)
assert(#delivered == 2 and sent[#sent].error.code == 'provider_history_unavailable')
assert(sent[#sent].error.message:find('missing_image_occurrence', 1, true))

-- A provider process that speaks JSON lines: its actor folds every broadcast
-- row, saved ones included, passes only live rows on, and publishes what the
-- process writes.
local compositor = require('libs.compositors.translated-provider')
local offered = {}
local lines_translator = {
  kinds = { completion_event = 'p.completion.event' },
  compaction_capability = cannot_compact,
  complete = translator.complete,
  outbound = function(env) return env.body end,
  inbound = function(env) offered[env.body.kind] = (offered[env.body.kind] or 0) + 1 end,
}
local process = compositor.json_lines(assert(compositor.spawn_spec('p', {'unused'}, {
  selected_provider = function() return 'p' end,
  translator = function() return lines_translator end,
  conversations = require('libs.provider-history').new(),
})))
local function process_write(_, line)
  return send(json.decode(line))
end
process.child = { write = process_write }
assert(process.name == 'p' and process.read_old and process.on_stdout and not process.to_plugin)
delivered, sent = {}, {}
local function invocation(id, target)
  local entry = row({ kind = provider.generate.kind, provider = 'p', model = 'm', request_id = id,
    conversation_id = 'c', watermark = 1, approval_policy = require('nefor.tool_approval').ReadOnly },
    'conversation-manager')
  entry.target = target
  return entry
end
process.receive_msg(fresh)
process.receive_msg(create)
process.read_old({ invocation('saved') }, 1)
process.receive_msg(invocation('elsewhere', 'other-provider'))
process.receive_msg(row({ kind = 'tool.result.pending', id = 'marker' }, 'basic-tools'))
assert(#delivered == 0, 'saved, owner-only and other-addressed rows stay off the process')
-- A second start and an end are nobody's to send once the session is open.
process.receive_msg(control('session_start', { session_id = 'other' }))
process.receive_msg(control('session_start', { request_id = 'open' }))
process.receive_msg(control('session_end'))
process.receive_msg(invocation('live'))
assert(#delivered == 1 and delivered[1].request_id == 'live' and delivered[1].watermark == 1,
  'the folded prefix reaches a live invocation: ' .. json.encode(delivered))
process.receive_msg(invocation('middle'))
assert(#sent == 1 and sent[1].request_id == 'middle' and sent[1].event == 'failed')
assert(sent[1].error.code == 'unavailable' and sent[1].error.message == 'not admitted')
process.on_stdout(json.encode({ kind = 'p.completion.event', request_id = 'live',
  event = 'completed', result = { text = 'ok' } }))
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
