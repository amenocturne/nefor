-- What a provider's own copy of a conversation gives the model: the same as the
-- conversation manager's, whatever came before and whatever is not its business.
local runtime = require('libs.conversation-manager.runtime')
local sessions = require('nefor.session_protocol')
local provider = require('nefor.provider_protocol')
local json = nefor.json
local sent, asked = {}, {}
nefor.engine = { now = function() return 't' end,
  send = function(payload) sent[#sent + 1] = json.decode(payload).body end }

local function actor(conversations)
  return require('libs.compositors.provider').new('p', function()
    return { stream = function(_, request, on_event)
      asked[#asked + 1] = { request = request, on_event = on_event }
      return { cancel = function() end }
    end }
  end, { conversations = conversations })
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
local function said(sequence, id, text)
  return { fact('message_started', sequence, { role = 'user', message_id = id }),
    fact('content_chunk_appended', sequence + 1, { message_id = id, chunk = { kind = 'text', data = text } }),
    fact('message_completed', sequence + 2, { message_id = id }) }
end
local function invocation(id, target)
  local entry = row({ kind = provider.generate.kind, provider = 'p', model = 'm', request_id = id,
    conversation_id = 'c', watermark = 1, approval_policy = 'Default' }, 'conversation-manager')
  entry.target = target
  return entry
end

-- Old session files have facts without a sender. They count only as saved rows.
local created = row(fact('created', 1, { provenance = { session = 's', purpose = 'lead' } }), 'conversation-manager')
local seed = { created }
for _, body in ipairs(said(2, 'legacy', 'from an old file')) do seed[#seed + 1] = row(body) end
assert(runtime.validate_import(seed))
local manager = runtime.build({ emit = function() end })
local owned = actor(require('libs.provider-history').new())
local shared = actor(manager._internals.reader())
manager.read_old(seed, #seed)
owned.read_old(seed, #seed)
for _, body in ipairs(said(5, 'not-accepted', 'live, and from nobody')) do owned.receive_msg(row(body)) end
shared.receive_msg(invocation('shared'))
owned.receive_msg(invocation('owned'))
assert(#asked == 2 and #sent == 0, json.encode(sent))
assert(#asked[1].request.messages == 1 and asked[1].request.messages[1].content == 'from an old file')
assert(require('libs.conversation-manager.domain').equal(asked[1].request, asked[2].request),
  'a saved row without a sender changed the request')

-- A copy that has missed something refuses, and says what.
local broken = actor(require('libs.provider-history').new())
broken.receive_msg(control('session_start'))
broken.receive_msg(created)
local bad = fact('message_started', 2, { role = 'user', message_id = 'corrupt' })
bad.image_acceptance = { occurrence = 'missing' }
broken.receive_msg(row(bad, 'conversation-manager'))
broken.receive_msg(invocation('unresolved-receipt'))
assert(#asked == 2 and sent[#sent].error.code == 'provider_history_unavailable')
assert(sent[#sent].error.message:find('missing_image_occurrence', 1, true))

-- Only a live request for this provider reaches the model, on top of what was saved.
asked, sent = {}, {}
local live = actor(require('libs.provider-history').new())
live.receive_msg(control('session_start'))
live.receive_msg(created)
live.read_old({ invocation('saved') }, 1)
live.receive_msg(invocation('elsewhere', 'other-provider'))
-- A second start and an end are nobody's to send once the session is open.
live.receive_msg(control('session_start', { session_id = 'other' }))
live.receive_msg(control('session_end'))
assert(#asked == 0 and #sent == 0)
live.receive_msg(invocation('live'))
assert(#asked == 1 and #sent == 0, json.encode(sent))
