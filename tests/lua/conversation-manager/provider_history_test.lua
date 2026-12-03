local runtime = require('libs.conversation-manager.runtime')
local sessions = require('nefor.session_protocol')
local provider = require('nefor.provider_protocol')
local json = nefor.json
local sent, delivered = {}, {}
nefor.engine = { now = function() return 't' end,
  send = function(payload) sent[#sent + 1] = json.decode(payload).body end }
local translator = {
  kinds = {},
  complete = function(request, context)
    return { request_id = request.request_id, messages = context.messages, watermark = context.watermark }
  end,
  deliver = function(body) delivered[#delivered + 1] = body end,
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
runtime.validate_import(seed)
local manager = runtime.build({ resume_id = 'resume', read_imported = true, emit = function() end })
local owned = spec({ own_history = true, import_opening = 'resume' })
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

local pending = spec({ own_history = true, import_opening = 'resume' })
for _, entry in ipairs({ seed[1], seed[2], started, acquisition }) do pending.fold_before_egress(entry) end
invoke(pending, 'still-opening', 2)
assert(#delivered == 3, 'a before-activation failure must not retire an active opening')
pending.fold_before_egress(failed)
invoke(pending, 'failed-opening', 2)
assert(#delivered == 3 and sent[#sent].error.code == 'provider_history_unavailable')
assert(sent[#sent].error.message:find('provider_history_opening_failed', 1, true))

local fresh = control('session_start')
local create = row(fact('created', 1, { provenance = { session = 's', purpose = 'lead' } }), 'conversation-manager')
pending.fold_before_egress(fresh)
pending.fold_before_egress(create)
local bad = fact('message_started', 2, { role = 'user', message_id = 'corrupt' })
bad.image_acceptance = { occurrence = 'missing' }
pending.fold_before_egress(row(bad, 'conversation-manager'))
invoke(pending, 'unresolved-receipt', 1)
assert(#delivered == 3 and sent[#sent].error.code == 'provider_history_unavailable')
assert(sent[#sent].error.message:find('missing_image_occurrence', 1, true))
pending.fold_before_egress(fresh)
pending.fold_before_egress(create)
invoke(pending, 'fresh-after-fault', 1)
assert(#delivered == 4 and delivered[4].watermark == 1, 'fresh start must clear the fold fault')
