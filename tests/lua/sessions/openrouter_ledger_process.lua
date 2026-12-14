-- Compose the example's configured exposure with a deterministic stdio peer.
local lua_root = assert(os.getenv('FIXTURE_LUA_ROOT'))
local config_root = './example'
package.path = config_root .. '/?.lua;' .. config_root .. '/?/init.lua;'
  .. lua_root .. '/?.lua;' .. lua_root .. '/?/init.lua;'
  .. lua_root .. '/../plugins/openai-provider/lua/?/init.lua'
local config = assert(require('runtime.preferences').resolve(require('config.defaults')))
local phase = assert(os.getenv('FIXTURE_PHASE'))
local restored = os.getenv('FIXTURE_SESSION_ID')
local actor, ncp = require('core.actor'), require('core.ncp')
ncp.set_protocol_name("fixture-config")
local emit = require('core.envelope').emit_as
local event = require('core.event')
local protocol = require('nefor.conversation_protocol')
local provider_protocol = require('nefor.provider_protocol')
local sessions_protocol = require('nefor.session_protocol')
local session_module = require('libs.sessions')
local replay = require('libs.sessions.replay')
local data = nefor.fs.data_root()
local sessions = assert(session_module.new { root = data .. '/sessions' })
local producer_id = sessions.producer_id()
local opening = { session_id = restored, producer_id = producer_id, request_id = 'open/' .. producer_id,
  resume_id = restored and session_module.new_resume_id() }
local query_id, flush_id = 'usage/' .. producer_id, 'flush/' .. producer_id
local source, usage_id = 'ledger-witness', 'openrouter/session-total'
local conversation_id = 'openrouter-ledger'
local p
for _, candidate in ipairs(require("config.provider_settings")) do
  if candidate.options.name == 'openrouter' then
    assert(candidate.wire.kind == 'openai' and candidate.wire.translator == 'openai-provider')
    p = candidate.options
  end
end
assert(p)
local manager = require('libs.conversation-manager.runtime')
local provider = assert(require('libs.compositors.provider').spawn_spec(p.name, {
  '/bin/sh', '-c', [=[
    printf '%s\n' '{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}'
    IFS= read -r line || exit 1
    case "$line" in *'"kind":"ready_ok"'*) ;; *) exit 1 ;; esac
    printf '%s\n' '{"type":"event","body":{"kind":"openrouter.ready"}}'
    while IFS= read -r line; do
      case "$line" in
        *'"kind":"openrouter.completion.request"'*)
          printf '%s\n' "$line" >> "$1"
          case "$line" in *'"request_id":"priced-invocation"'*) ;; *) exit 2 ;; esac
          usage='{"type":"event","body":{"kind":"completion.event","request_id":"priced-invocation","event":"usage","completion_id":"priced-completion","usage":{"extensions":{"cost":1.175,"is_byok":false}}}}'
          # A retried observation for the same completion is not a second charge.
          printf '%s\n' "$usage" "$usage" '{"type":"event","body":{"kind":"completion.event","request_id":"priced-invocation","event":"completed"}}'
          ;;
      esac
    done
  ]=], 'offline-openrouter', data .. '/completion-requests.jsonl',
}, {
  translator = require('openai-provider').translator,
  selected_provider = function() return config.default_provider end,
  static_token = p.static_token,
  conversations = require('libs.provider-history').new { import_opening = phase == 'cold' and opening.resume_id or nil },
  import_opening = phase == 'cold' and opening.resume_id or nil,
  request_additions = p.request_additions,
  usage = p.usage,
}))

local exposed, opened, started, asked, forwarded, reported, snapshot
local function query()
  asked = true
  emit(source, nil, protocol.usage_query { request_id = query_id, usage_ids = { usage_id } })
end
local function advance()
  if started or not exposed or not opened then return end
  started = true
  if phase == 'live' then
    emit(source, nil, { kind = 'chat.input.submit', text = 'open durable accounting witness' })
    emit(source, nil, protocol.fact_append { fact = {
      kind = 'created', event_id = 'create-openrouter-ledger', conversation_id = conversation_id,
      provenance = { session = sessions.current_id(), purpose = 'lead' },
    } })
  else
    query()
  end
end

function dispatch(log)
  ncp.dispatch(log, function(_, peer) return peer == p.name end)
end
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch
actor.spawn(sessions)
actor.spawn(manager.build { read_imported = phase == 'cold', resume_id = opening.resume_id })
actor.spawn(provider)
actor.spawn { name = source, receive_msg = function(entry)
  local decoded = event.decode(entry)
  if not decoded or entry.historical or not replay.original_broadcast_step(entry) then return end
  local body, from = decoded.body, decoded.decoded.from
  local control = replay.bus_control(entry, decoded.decoded)
  if from == 'conversation-manager' and body.kind == protocol.usage_exposed.kind and body.owner == p.name then
    assert(#body.usage_ids == 1 and body.usage_ids[1] == usage_id)
    exposed = true
    advance()
  elseif (control == sessions_protocol.resume_ended.kind and replay.same_opening(opening, body))
      or (phase == 'live' and control == sessions_protocol.session_start.kind
        and body.producer_id == producer_id and body.request_id == opening.request_id) then
    opened = true
    advance()
  elseif phase == 'live' and from == 'conversation-manager' and body.kind == protocol.fact_recorded.kind
      and body.event.event_id == 'create-openrouter-ledger' then
    emit(source, nil, provider_protocol.invoke_requested { conversation_id = conversation_id,
      request_id = 'priced-invocation', provider = p.name, model = 'offline-model', approval_policy = 'Default' })
  elseif phase == 'live' and from == 'conversation-manager' and body.kind == provider_protocol.event.kind
      and body.request_id == 'priced-invocation' and body.event == 'completed' then
    assert(not asked)
    query()
  elseif body.request_id == query_id then
    if from == 'conversation-manager' and body.kind == protocol.usage_query_forwarded.kind then
      assert(asked and opened and exposed and not forwarded and body.owner == p.name and body.requester == source)
      assert(#body.usage_ids == 1 and body.usage_ids[1] == usage_id)
      forwarded = true
    elseif from == p.name and body.kind == protocol.usage_snapshot_reported.kind then
      assert(forwarded and not reported)
      reported = true
    elseif from == 'conversation-manager' and body.kind == protocol.usage_snapshot.kind then
      assert(reported and not snapshot and body.requester == source)
      snapshot = body.values
      emit(source, 'sessions', sessions_protocol.flush_requested { request_id = flush_id })
    end
  elseif from == 'sessions' and body.kind == sessions_protocol.flush_done.kind and body.request_id == flush_id then
    assert(snapshot and body.session_id == sessions.current_id() and body.producer_id == producer_id and not body.error)
    local out = assert(io.open(data .. '/openrouter-observed.json', 'w'))
    assert(out:write(nefor.json.encode { session_id = sessions.current_id(), producer_id = producer_id,
      query_id = query_id, values = snapshot }))
    assert(out:close())
    nefor.engine.exit(0)
  end
end }
actor.install()
if phase == 'cold' then
  local imported, count = sessions.init_import(restored, opening.request_id, opening.resume_id, manager.validate_import)
  assert(imported)
  nefor.bus.set_resumed_predicate(function(position) return position <= count end)
else
  assert(sessions.init(restored, opening.request_id, opening.resume_id))
end
