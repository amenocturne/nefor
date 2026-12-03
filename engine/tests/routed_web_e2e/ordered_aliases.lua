package.path = table.concat({ ROOT .. '/lua/?.lua', ROOT .. '/lua/?/init.lua',
  ROOT .. '/plugins/openai-provider/lua/?/init.lua',
  ROOT .. '/plugins/chatgpt-provider/lua/?/init.lua', package.path }, ';')
local actor, ncp = require('core.actor'), require('core.ncp')
local emit = require('core.envelope').emit_as
local sessions = require('nefor.session_protocol')
local protocol = require('nefor.provider_protocol')
local agent = require('libs.compositors.provider')
local adapter = require('chatgpt-provider')
function dispatch(log) ncp.dispatch(log) end
function invoke_from_plugin(source, payload) ncp.invoke_from_plugin(source, payload) end
actor.install()

local shared = not OWNED and require('libs.conversation-manager.service').new()
local selected, model, cid, seq = 'alias-a', 'gpt-test', 'ordered-conversation', 0
for _, name in ipairs({ 'alias-a', 'alias-b' }) do
  actor.spawn(assert(agent.spawn_spec(name, { PROVIDER_BINARY, '--name', name, '--base-url', ENDPOINT }, {
    own_history = OWNED, conversations = shared and shared:reader() or nil,
    selected_provider = function() return selected end,
    translator = adapter.translator, tool_gate = 'unused-gate', static_token = 'witness-' .. name,
  })))
end

local function fact(kind, fields)
  seq = seq + 1
  fields.kind, fields.event_id, fields.conversation_id = kind, 'fact-' .. seq, cid
  local event
  if OWNED then
    fields.sequence = seq
    event = fields
  else
    local state, err, _
    state, err, _, event = shared:writer():append(fields)
    assert(state, err and err.code)
  end
  emit('conversation-manager', nil, { kind = 'conversation.fact.recorded', session_id = 's', event = event })
end
local function message(id, text)
  fact('message_started', { message_id = id, role = 'user' })
  fact('content_chunk_appended', { message_id = id, chunk = { kind = 'text', data = text } })
  fact('message_completed', { message_id = id })
end
local function generate(id)
  emit('conversation-manager', nil, protocol.generate { request_id = id, conversation_id = cid,
    model = model, provider = selected, approval_policy = 'Default', watermark = seq })
end
local function control(constructor, starting)
  emit('sessions', nil, constructor { session_id = 's', producer_id = 'ordered', request_id = 'open',
    resume_id = 'resume', from_resume = starting or nil })
end
local function finish(code, reason)
  io.stderr:write(reason, '\n')
  nefor.engine.shutdown { code = code, reason = reason, grace_ms = 1000 }
end
local observed = assert(io.open(TRACE, 'w'))
local ready, launched = {}, false
local target = { first = 'alias-a', second = 'alias-b' }
actor.spawn { name = 'ordered-alias-driver', receive_msg = function(entry)
  local env = nefor.json.decode(entry.payload)
  local b = env.body
  if type(b) ~= 'table' then return end
  if b.kind == 'chat.auth.status' and b.state == 'connected' then
    ready[b.provider] = true
    if launched or not ready['alias-a'] or not ready['alias-b'] then return end
    launched = true
    control(sessions.session_start, true)
    control(sessions.replay_start)
    generate('saved-invocation')
    control(sessions.replay_end)
    control(sessions.resume_ended)
    fact('created', { provenance = { provider = selected, model = model } })
    message('before', 'before first request')
    generate('first')
    -- In the owned branch the later fact is already on the broker log when
    -- the first invocation is read; the shared run supplies the exact prefix.
    if OWNED then message('after', 'after first request') end
  elseif b.kind == protocol.event_reported.kind then
    local id = b.request_id
    if not target[id] or b.provider ~= target[id] then finish(1, 'unexpected provider event: ' .. nefor.json.encode(b)); return end
    if b.event == 'failed' or b.event == 'error' then finish(1, nefor.json.encode(b)); return end
    if b.event == 'text_delta' or b.event == 'completed' then
      assert(observed:write(nefor.json.encode({ request_id = id, provider = b.provider, event = b.event,
        text = b.event == 'text_delta' and b.text or nil }), '\n'))
      assert(observed:flush())
    end
    if b.event == 'completed' and id == 'first' then
      if not OWNED then message('after', 'after first request') end
      selected = 'alias-b'
      generate('second')
    elseif b.event == 'completed' and id == 'second' then
      observed:close()
      finish(0, 'both physical peers settled their own invocation')
    end
  end
end }
