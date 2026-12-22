-- Compose the example's configured exposure with a deterministic JSON-lines peer.
local lua_root = assert(os.getenv('FIXTURE_LUA_ROOT'))
local config_root = './example'
package.path = config_root .. '/?.lua;' .. config_root .. '/?/init.lua;'
  .. lua_root .. '/?.lua;' .. lua_root .. '/?/init.lua;'
  .. lua_root .. '/../plugins/openai-provider/lua/?/init.lua'
local config = assert(require('runtime.preferences').resolve(require('config.defaults')))
local phase = assert(os.getenv('FIXTURE_PHASE'))
local restored = os.getenv('FIXTURE_SESSION_ID')
local actor = require('core.actor')
local emit = require('core.envelope').emit_as
local event = require('core.event')
local protocol = require('nefor.conversation_protocol')
local account_usage = require('nefor.account_usage_protocol')
local provider_protocol = require('nefor.provider_protocol')
local sessions_protocol = require('nefor.session_protocol')
local session_module = require('libs.sessions')
local replay = require('libs.sessions.replay')
local data = nefor.fs.data_root()
local sessions = assert(session_module.new { root = data .. '/sessions' })
local producer_id = sessions.producer_id()
local opening = { session_id = restored, producer_id = producer_id, request_id = 'open/' .. producer_id,
  resume_id = restored and session_module.new_resume_id() }
local flush_id = 'flush/' .. producer_id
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
local compositor = require('libs.compositors.provider')
local provider = assert(compositor.spawn_spec(p.name, {
  '/bin/sh', '-c', [=[
    printf '%s\n' '{"ready":true}' '{"kind":"openrouter.hello"}'
    while IFS= read -r line; do
      case "$line" in
        *'"kind":"openrouter.completion.request"'*)
          printf '%s\n' "$line" >> "$1"
          case "$line" in *'"request_id":"priced-invocation"'*) ;; *) exit 2 ;; esac
          usage='{"kind":"openrouter.completion.event","request_id":"priced-invocation","event":"usage","completion_id":"priced-completion","usage":{"extensions":{"cost":1.175,"is_byok":false}}}'
          # A retried observation for the same completion is not a second charge.
          printf '%s\n' "$usage" "$usage" '{"kind":"openrouter.completion.event","request_id":"priced-invocation","event":"completed"}'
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
provider = compositor.json_lines(provider)

local ready, opened, started, asked, snapshot
local function query()
  asked = true
  emit(source, nil, account_usage.query { usage_ids = { usage_id } })
end
local function advance()
  if started or not ready or not opened then return end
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

invoke_from_plugin_batch = actor.invoke_from_plugin_batch
actor.spawn(sessions)
actor.spawn(manager.build { read_imported = phase == 'cold', resume_id = opening.resume_id })
actor.spawn(provider)
actor.spawn { name = source, receive_msg = function(entry)
  local decoded = event.decode(entry)
  if not decoded or entry.historical or not replay.original_broadcast_step(entry) then return end
  local body, from = decoded.body, decoded.decoded.from
  local control = replay.bus_control(entry, decoded.decoded)
  if from == p.name and body.kind == p.name .. '.hello' then
    ready = true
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
  elseif from == p.name and body.kind == account_usage.values.kind and asked then
    assert(not snapshot)
    snapshot = body.values
    emit(source, 'sessions', sessions_protocol.flush_requested { request_id = flush_id })
  elseif from == 'sessions' and body.kind == sessions_protocol.flush_done.kind and body.request_id == flush_id then
    assert(snapshot and body.session_id == sessions.current_id() and body.producer_id == producer_id and not body.error)
    local out = assert(io.open(data .. '/openrouter-observed.json', 'w'))
    assert(out:write(nefor.json.encode { session_id = sessions.current_id(), producer_id = producer_id,
      values = snapshot }))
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
