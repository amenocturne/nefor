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
local replay = require('libs.sessions.replay')
local history = replay.reader()
local session_root = nefor.fs.data_root() .. '/sessions'
local sessions = assert(session_module.new { root = session_root })
local ready, opened, asked = false, false, false
local request_id = 'probe-open'
local opening = { session_id = restored, producer_id = sessions.producer_id(), request_id = request_id,
  resume_id = restored and session_module.new_resume_id() }
local query_id = 'meter-probe/' .. sessions.producer_id()
local query_seen = false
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
  own_history = true, import_opening = phase == 'cold' and opening.resume_id or nil,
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

local projected_target, received_target = 0, 0
local receive = provider.to_plugin
provider.to_plugin = function(envs)
  for _, env in ipairs(envs) do
    if env.replay and env.body.contribution_id == 'not-broadcast' then
      assert(env.from == meter and not env.original_broadcast_step)
      received_target = received_target + 1
    end
  end
  return receive(envs)
end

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
    owner = meter, request_id = query_id, usage_ids = { usage_id },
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
  local historical = history(entry, decoded.decoded)
  if not entry.historical and historical and entry.target == 'fixture-target'
      and decoded.body.contribution_id == 'not-broadcast' then
    projected_target = projected_target + 1
  end
  if historical or not replay.original_broadcast_step(entry) then return end
  local body = decoded.body
  local control = replay.bus_control(entry, decoded.decoded)
  if body.kind == 'fixture.meter_ready' and decoded.decoded.from == meter then
    ready = true
    -- Keep file-only replay, but start one open after NCP attachment:
    -- attach catch-up skips other peers' addressed rows before the wrapper.
    if phase == 'framed-ready' then assert(sessions.init(restored, request_id, opening.resume_id)) end
    advance()
  elseif (control == sessions_protocol.resume_ended.kind and replay.same_opening(opening, body))
      or (phase == 'live' and control == sessions_protocol.session_start.kind
        and body.producer_id == opening.producer_id and body.request_id == request_id) then
    opened = true
    advance()
  elseif asked and decoded.decoded.from == 'conversation-manager' and body.kind == protocol.usage_query_forwarded.kind
      and body.request_id == query_id then
    assert(opened and ready)
    query_seen = true
  elseif query_seen and decoded.decoded.from == meter and body.kind == protocol.usage_snapshot_reported.kind
      and body.request_id == query_id then
    local out = assert(io.open(nefor.fs.data_root() .. '/ledger-observed.json', 'w'))
    out:write(nefor.json.encode({ session_id = sessions.current_id(), producer_id = sessions.producer_id(),
      projected_target = projected_target, received_target = received_target,
      query_id = query_id, direct = provider._internals.usage_value(usage_id), reported = body.values }))
    out:close()
    nefor.engine.shutdown { code = 0, reason = 'ledger observation complete', grace_ms = 100 }
  end
end }
actor.install()
if phase == 'cold' then
  assert(sessions.init_import(restored, request_id, opening.resume_id, manager.validate_import))
elseif phase ~= 'framed-ready' then
  assert(sessions.init(restored, request_id, opening.resume_id))
end
