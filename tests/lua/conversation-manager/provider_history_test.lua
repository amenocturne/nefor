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
local owned = spec({ conversations = require('libs.provider-history').new { import_opening = 'resume' } })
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

local shared_missing = spec({ conversations = { context = function()
  return nil, { code = 'reader_specific_error' }
end } })
invoke(shared_missing, 'missing-shared-context', 2)
assert(#delivered == 2 and sent[#sent].request_id == 'missing-shared-context')
assert(sent[#sent].error.code == 'conversation_not_found')

local pending = spec({ conversations = require('libs.provider-history').new { import_opening = 'resume' } })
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

local handled = spec({ conversations = require('libs.provider-history').new {}, hooks = { intercept_to_plugin = function(env)
  if env.body.request_id == 'middle' then error('provider callback failed before pending registration') end
end } })
handled.fold_before_egress(fresh)
handled.fold_before_egress(create)
invoke(handled, 'first', 1)
assert(not pcall(invoke, handled, 'middle', 1))
invoke(handled, 'last', 1)
local function callback_failure(provider_name)
  handled.receive_msg(row({ kind = 'ncp.delivery_failed', peer = 'p', extent = 'unknown', count = 1,
    positioned_callback = true, correlations = {{ kind = provider.generate.kind, request_id = 'middle',
      conversation_id = 'c', provider = provider_name }} }, 'engine'))
end
local reports = #sent
callback_failure('other')
assert(#sent == reports, 'the wrong provider cannot settle the invocation')
callback_failure('p')
local terminal = sent[#sent]
assert(#sent == reports + 1 and terminal.event == 'error' and terminal.request_id == 'middle')
assert(terminal.error.code == 'provider_delivery_failed' and terminal.error.outcome == 'unknown')
local inflight = handled._internals.pending_requests()
assert(inflight.first and inflight.last and not inflight.middle, 'unrelated requests remain in flight')

-- A provider process that speaks JSON lines: its actor folds every broadcast
-- row, saved ones included, passes only live rows on, and publishes what the
-- process writes.
local compositor = require('libs.compositors.provider')
local lines_translator = {
  kinds = { completion_event = 'p.completion.event' },
  complete = translator.complete,
  deliver = function(body) delivered[#delivered + 1] = body end,
  maybe_inject_static_token = function() end,
  outbound = function(env) return env.body end,
  inbound = function() return nil end,
}
local process = compositor.json_lines(assert(compositor.spawn_spec('p', {'unused'}, {
  selected_provider = function() return 'p' end,
  translator = function() return lines_translator end,
  conversations = require('libs.provider-history').new {},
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
process.receive_msg(invocation('live'))
assert(#delivered == 1 and delivered[1].request_id == 'live' and delivered[1].watermark == 1,
  'the folded prefix reaches a live invocation: ' .. json.encode(delivered))
process.from_plugin_lines({ json.encode({ kind = 'p.completion.event', request_id = 'live',
  event = 'completed', result = { text = 'ok' } }) })
local reported = sent[#sent]
assert(reported.kind == provider.event_reported.kind and reported.provider == 'p'
  and reported.request_id == 'live' and reported.event == 'completed', json.encode(sent))

-- Handling a row that raises part way settles the invocation it carried.
nefor.engine.error_kind = function() return nil end
local logged = {}
nefor.log = { error = function(message) logged[#logged + 1] = message end }
local failing = compositor.json_lines(assert(compositor.spawn_spec('p', {'unused'}, {
  selected_provider = function() return 'p' end,
  translator = function() return lines_translator end,
  conversations = require('libs.provider-history').new {},
  hooks = { intercept_to_plugin = function(env)
    if env.body.request_id == 'raises' then error('hook failed before the request was sent') end
  end },
})))
sent = {}
failing.receive_msg(fresh)
failing.receive_msg(create)
failing.receive_msg(invocation('raises'))
local settled = sent[#sent]
assert(#logged == 1 and settled and settled.request_id == 'raises' and settled.event == 'error'
  and settled.error.code == 'provider_delivery_failed', json.encode(sent))
