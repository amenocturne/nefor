local lua_root = assert(os.getenv('FIXTURE_LUA_ROOT'))
package.path = lua_root .. '/?.lua;' .. lua_root .. '/?/init.lua;' .. package.path
local phase = assert(os.getenv('FIXTURE_PHASE'))
local restored = os.getenv('FIXTURE_SESSION_ID')
local actor, ncp = require('core.actor'), require('core.ncp')
local emit = require('core.envelope').emit_as
local event = require('core.event')
local protocol = require('nefor.conversation_protocol')
local sessions_protocol = require('nefor.session_protocol')
local session_module = require('libs.sessions')
local session_root = nefor.fs.data_root() .. '/sessions'
local sessions = assert(session_module.new { root = session_root })
local ready, opened, asked = false, false, false
local opening = restored and session_module.new_resume_id()
local meter, usage_id, recorded = 'meter', 'meter/session-total', 'meter.usage.cost_contribution.recorded'
local manager = require('libs.conversation-manager.runtime')
local provider = assert(require('libs.compositors.provider').spawn_spec(meter, {
  '/bin/sh', '-c', [=[
    printf '%s\n' '{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}'
    IFS= read -r line || exit 1
    printf '%s\n' '{"type":"event","body":{"kind":"fixture.meter_ready"}}'
    exec /bin/cat >/dev/null
  ]=],
}, {
  own_history = true, import_opening = phase == 'cold' and opening or nil,
  selected_provider = function() return meter end,
  translator = function()
    return { kinds = { ready = 'ready' }, maybe_inject_static_token = function() end,
      outbound = function(env) if env.body.kind == 'fixture.meter_ready' then return env.body end end,
      publish = function(source, body) emit(source, nil, body) end,
      inbound = function() return nil end,
      deliver = function() error('history must not invoke the native peer') end }
  end,
  usage = { exposures = {{ usage_id = usage_id, initial = { kind = 'unknown' } }},
    contributions = {{ usage_id = usage_id, event_kind = recorded, extension = 'cost', currency = 'USD' }} },
}))

local function advance()
  if asked or not opened or not ready then return end
  asked = true
  if phase == 'live' then
    emit('fixture', nil, { kind = 'chat.input.submit', text = 'open durable accounting witness' })
    local function cost(id, amount)
      provider._internals.record_configured_usage({ event = 'usage', completion_id = id,
        request_id = 'request-' .. id, usage = { extensions = { cost = amount } } })
    end
    cost('one', '0.125')
    cost('two', '1.05')
    -- Saved duplicates are idempotent and a different sender cannot contribute.
    local duplicate = { kind = recorded, usage_id = usage_id, contribution_id = 'one', amount = '0.125', currency = 'USD' }
    emit(meter, nil, duplicate)
    emit('other', nil, { kind = recorded, usage_id = usage_id, contribution_id = 'not-owner', amount = '9', currency = 'USD' })
    emit(meter, 'fixture-target', { kind = recorded, usage_id = usage_id, contribution_id = 'not-broadcast', amount = '9', currency = 'USD' })
  end
  emit('conversation-manager', nil, protocol.usage_query_forwarded {
    owner = meter, request_id = 'meter-probe', usage_ids = { usage_id },
  })
end

function dispatch(log)
  ncp.dispatch(log, function(_, peer) return peer == meter end)
end
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch
actor.spawn(sessions)
actor.spawn(provider)
nefor.plugins.spawn { name = 'fixture-target', command = { '/bin/cat' } }
actor.spawn { name = 'ledger-witness', receive_msg = function(entry)
  local decoded = event.decode(entry)
  if not decoded then return end
  local body = decoded.body
  if body.kind == 'fixture.meter_ready' and decoded.decoded.from == meter then
    ready = true
    advance()
  elseif decoded.decoded.from == 'sessions' and (body.kind == sessions_protocol.resume_ended.kind
      or (phase == 'live' and body.kind == sessions_protocol.session_start.kind)) then
    opened = true
    advance()
  elseif decoded.decoded.from == meter and body.kind == protocol.usage_snapshot_reported.kind
      and body.request_id == 'meter-probe' then
    local out = assert(io.open(nefor.fs.data_root() .. '/ledger-observed.json', 'w'))
    out:write(nefor.json.encode({ session_id = sessions.current_id(), producer_id = sessions.producer_id(),
      direct = provider._internals.usage_value(usage_id), reported = body.values }))
    out:close()
    nefor.engine.shutdown { code = 0, reason = 'ledger observation complete', grace_ms = 100 }
  end
end }
actor.install()
if phase == 'cold' then
  assert(sessions.init_import(restored, 'probe-open', opening, manager.validate_import))
else
  assert(sessions.init(restored, 'probe-open', opening))
end
