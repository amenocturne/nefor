-- The example's OpenRouter with an ordinary table in place of plugins/openai.
local lua_root = assert(os.getenv('FIXTURE_LUA_ROOT'))
local config_root = './example'
package.path = config_root .. '/?.lua;' .. config_root .. '/?/init.lua;'
  .. lua_root .. '/?.lua;' .. lua_root .. '/?/init.lua'
local config = assert(require('runtime.settings').resolve(require('config.settings'), {}, {}))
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
local opening = { session_id = restored, producer_id = producer_id, request_id = 'open/' .. producer_id }
local flush_id = 'flush/' .. producer_id
local source, usage_id = 'ledger-witness', 'openrouter/session-total'
local conversation_id = 'openrouter-ledger'
local p
for _, candidate in ipairs(require("config.provider_settings")) do
  if candidate.name == 'openrouter' then p = candidate end
end
assert(p and p.kind == 'openai')
local providers = require('runtime.providers')
assert(providers.usage_id(p) == usage_id)
local manager = require('libs.conversation-manager.runtime')
package.preload.openai = function()
  local client = {}
  function client:stream(request, on_event)
    local out = assert(io.open(data .. '/completion-requests.jsonl', 'a'))
    assert(out:write(nefor.json.encode(request.additions), '\n'))
    assert(out:close())
    local usage = { extensions = { cost = 1.175, is_byok = false } }
    -- A retried observation for the same completion is not a second charge.
    on_event { kind = 'usage', completion_id = 'priced-completion', usage = usage }
    on_event { kind = 'usage', completion_id = 'priced-completion', usage = usage }
    on_event { kind = 'completed' }
    return { cancel = function() end }
  end
  return { start = function(options)
    function client:connect()
      nefor.engine.defer(options.on_ready)
      return client
    end
    return client
  end }
end
local provider = assert(providers.actors({ p }, { binaries = {}, settings = { provider = 'another' } }))[1]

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

actor.spawn(sessions)
actor.spawn(manager.build {  })
actor.spawn(provider)
actor.spawn { name = source, receive_msg = function(entry)
  local decoded = event.decode(entry)
  if not decoded or not replay.original_broadcast_step(entry) then return end
  local body, from = decoded.body, decoded.decoded.from
  local control = replay.bus_control(entry, decoded.decoded)
  if from == p.name and body.kind == p.name .. '.hello' then
    ready = true
    advance()
  elseif control == sessions_protocol.session_start.kind
      and body.producer_id == opening.producer_id then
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
if phase == 'cold' then
  local saved = assert(sessions.open_saved(restored, manager.validate_import))
  actor.install(saved.rows)
  saved.activate()
else
  actor.install()
  assert(sessions.init(opening.request_id))
end
