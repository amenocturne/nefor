local lua_root = assert(os.getenv('FIXTURE_LUA_ROOT'))
local example = assert(os.getenv('FIXTURE_EXAMPLE'))
package.path = example .. '/?.lua;' .. lua_root .. '/?.lua;' .. lua_root .. '/?/init.lua;' .. package.path
local phase = assert(os.getenv('FIXTURE_PHASE'))
local restored = os.getenv('FIXTURE_SESSION_ID')
local actor = require('core.actor')
local emit = require('core.envelope').emit_as
local event = require('core.event')
local account_usage = require('nefor.account_usage_protocol')
local sessions_protocol = require('nefor.session_protocol')
local session_module = require('libs.sessions')
local replay = require('libs.sessions.replay')
local session_root = nefor.fs.data_root() .. '/sessions'
local sessions = assert(session_module.new { root = session_root })
local ready, opened, asked = false, false, false
local request_id = 'probe-open'
local opening = { session_id = restored, producer_id = sessions.producer_id(), request_id = request_id }
local query_seen = false
local meter, usage_id, recorded = 'meter', 'meter/session-total', 'meter.usage.cost_contribution.recorded'
local provider = require('runtime.provider_actor').new(meter, function(hooks)
  local client = {}
  function client:connect()
    nefor.engine.defer(hooks.on_ready)
    return self
  end
  function client:stream(_, on_event)
    assert(phase == 'live', 'history must not ask the model')
    on_event { kind = 'usage', usage = { cost = 1.125 } }
    on_event { kind = 'completed' }
    return { cancel = function() end }
  end
  return client
end, {
  usage = { exposures = {{ usage_id = usage_id, initial = { kind = 'unknown' } }},
    contributions = {{ usage_id = usage_id, event_kind = recorded, price = function(usage) return usage.cost end, currency = 'USD' }} },
})

local provider_protocol = require('nefor.provider_protocol')
local function ask()
  emit('ledger-witness', nil, account_usage.query { usage_ids = { usage_id } })
end
local function advance()
  if asked or not opened or not ready then return end
  asked = true
  if phase == 'live' then
    emit('fixture', nil, { kind = 'chat.input.submit', text = 'open durable accounting witness' })
    emit('fixture', nil, require('nefor.conversation_protocol').opened { conversation_id = 'c', run_id = 'lead',
      principal = 'lead', system = '' })
    emit('fixture', nil, provider_protocol.generate { provider = meter, request_id = 'request',
      conversation_id = 'c', model = 'm', approval_policy = 'Default', messages = { { role = 'user', content = 'hi' } } })
    -- Saved duplicates are idempotent and a different sender cannot contribute.
    local duplicate = { kind = recorded, usage_id = usage_id, request_id = 'request', amount = 1.125, currency = 'USD' }
    emit(meter, nil, duplicate)
    emit('other', nil, { kind = recorded, usage_id = usage_id, request_id = 'not-owner', amount = 9, currency = 'USD' })
    emit(meter, 'fixture-target', { kind = recorded, usage_id = usage_id, request_id = 'not-broadcast', amount = 9, currency = 'USD' })
  else
    ask()
  end
end

actor.spawn(sessions)
actor.spawn(provider)
actor.spawn { name = 'ledger-witness', receive_msg = function(entry)
  local decoded = event.decode(entry)
  if not decoded then return end
  if not replay.broadcast_step(entry) then return end
  local body = decoded.body
  local control = replay.bus_control(entry, decoded.decoded)
  if body.kind == 'meter.hello' and decoded.decoded.from == meter then
    ready = true
    advance()
  elseif control == sessions_protocol.session_start.kind
      and body.producer_id == opening.producer_id then
    opened = true
    advance()
  elseif phase == 'live' and body.kind == provider_protocol.event.kind and body.event == 'completed' then
    ask()
  elseif asked and decoded.decoded.from == 'ledger-witness' and body.kind == account_usage.query.kind then
    assert(opened and ready)
    query_seen = true
  elseif query_seen and decoded.decoded.from == meter and body.kind == account_usage.values.kind then
    local out = assert(io.open(nefor.fs.data_root() .. '/ledger-observed.json', 'w'))
    out:write(nefor.json.encode({ session_id = sessions.current_id(), producer_id = sessions.producer_id(),
      reported = body.values }))
    out:close()
    nefor.engine.exit(0)
  end
end }
if phase == 'cold' then
  local saved = assert(sessions.open_saved(restored, function() return true end))
  actor.install(saved.rows)
  saved.activate()
else
  actor.install()
  assert(sessions.init(opening.request_id))
end
