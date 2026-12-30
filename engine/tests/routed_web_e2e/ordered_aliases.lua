package.path = table.concat({ ROOT .. '/examples/nefor-agent/?.lua', ROOT .. '/lua/?.lua', ROOT .. '/lua/?/init.lua',
  ROOT .. '/plugins/chatgpt/lua/?/init.lua', package.path }, ';')
local actor = require('core.actor')
local emit = require('core.envelope').emit_as
local conversation = require('nefor.conversation_protocol')
local protocol = require('nefor.provider_protocol')
actor.install()

for _, name in ipairs({ 'alias-a', 'alias-b' }) do
  actor.spawn(require('runtime.provider_actor').new(name, function(hooks)
    return require('chatgpt').start { name = name, program = PROVIDER_BINARY, base_url = ENDPOINT,
      token = 'witness-' .. name, on_ready = hooks.on_ready, on_account = hooks.on_account }
  end, {}))
end

local function generate(id, provider, prompt)
  emit('conversation', nil, protocol.generate { request_id = id, conversation_id = 'ordered-conversation',
    model = 'gpt-test', provider = provider, approval_policy = 'Default',
    messages = { { role = 'user', content = prompt } } })
end
local function finish(code, reason)
  io.stderr:write(reason, '\n')
  nefor.engine.exit(code)
end
local observed = assert(io.open(assert(TRACE), 'w'))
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
    emit('conversation', nil, conversation.opened { conversation_id = 'ordered-conversation', run_id = 'lead',
      principal = 'lead', system = '' })
    generate('first', 'alias-a', 'first prompt')
  elseif b.kind == protocol.event.kind then
    local id = b.request_id
    if not target[id] or b.provider ~= target[id] then finish(1, 'unexpected provider event: ' .. nefor.json.encode(b)); return end
    if b.event == 'failed' or b.event == 'error' then finish(1, nefor.json.encode(b)); return end
    if b.event == 'text_delta' or b.event == 'completed' then
      assert(observed:write(nefor.json.encode({ request_id = id, provider = b.provider, event = b.event,
        text = b.event == 'text_delta' and b.text or nil }), '\n'))
      assert(observed:flush())
    end
    if b.event == 'completed' and id == 'first' then
      generate('second', 'alias-b', 'second prompt')
    elseif b.event == 'completed' and id == 'second' then
      observed:close()
      finish(0, 'both physical peers settled their own invocation')
    end
  end
end }
