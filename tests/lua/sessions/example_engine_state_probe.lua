-- Loaded only by a disposable copy of the example configuration. These
-- handles observe the actual owners; none rebuilds a second view from disk.
local mode = assert(os.getenv('NEFOR_TEST_FILE_ONLY_PHASE'))
local actor = require('core.actor')
local event = require('core.event')
local replay = require('libs.sessions.replay').reader()
local loop_protocol = require('nefor.agentic_loop_protocol')
local provider_protocol = require('nefor.provider_protocol')
local tool_protocol = require('nefor.tool_protocol')
local providers = require('libs.compositors.provider')
local provider_history = require('libs.provider-history')
local copy = require('nefor.json_copy').copy
local actors, physical, history = {}, {}, {}
local registrations, effects = {}, {}
local latest_history
local spawn_actor, spawn_physical = actor.spawn, nefor.plugins.spawn
actor.spawn = function(spec)
  spawn_actor(spec)
  assert(not actors[spec.name], 'unexpected duplicate actor ' .. spec.name)
  actors[spec.name] = spec
end
nefor.plugins.spawn = function(spec)
  spawn_physical(spec)
  assert(not physical[spec.name])
  physical[spec.name] = true
end
local new_history = provider_history.new
provider_history.new = function(...)
  latest_history = new_history(...)
  return latest_history
end
local spawn_provider = providers.spawn_spec
providers.spawn_spec = function(name, ...)
  latest_history = nil
  local spec, err = spawn_provider(name, ...)
  if spec then history[name] = assert(latest_history, 'provider did not create its own fold') end
  return spec, err
end

local function inspect()
  local recorder = assert(actors.sessions)
  local manager = assert(actors['conversation-manager'])._internals
  local loop = assert(actors['agentic-loop'])
  local ids = {}
  local conversations = {}
  local reader = manager.reader()
  local active = manager.active_conversation_id()
  for _, projection in ipairs(reader:list()) do
    local id = assert(projection.id or projection.conversation_id)
    ids[#ids + 1] = id
    conversations[id] = { projection = projection, context = reader:context(id), watermark = reader:watermark(id) }
  end
  assert(#ids > 0 and active and conversations[active], 'nonempty active lead history required')
  local local_context = {}
  for name, owner in pairs(history) do
    assert(not owner.fault())
    local state = {}
    for _, id in ipairs(ids) do state[id] = assert(owner:context(id), name .. ' missing ' .. id) end
    local_context[name] = state
  end
  local source_tools, roster = {}, {}
  for name, spec in pairs(actors) do
    roster[name] = spec.command and 'native-wrapper' or 'lua'
    if spec.source and spec.source.advertisement then source_tools[name] = spec.source.advertisement('tool-gate') end
  end
  local f = assert(io.open('actor-observation.json', 'w'))
  assert(f:write(nefor.json.encode({ session_id = recorder.current_id(), producer_id = recorder.producer_id(),
    actors = roster, native_peers = physical, source_tools = source_tools, registrations = registrations,
    manager = { active = active, conversations = conversations }, loop = { history = loop.history(), selection = loop.model_snapshot() },
    provider_contexts = local_context, effects = effects }), '\n'))
  assert(f:close())
end

nefor.bus.on_event('*', function(row)
  local decoded = event.decode(row)
  if not decoded or replay(row, decoded.decoded) then return end
  local b = decoded.body
  if b.kind == tool_protocol.registered.kind and decoded.decoded.from == 'tool-gate' then
    registrations = {}
    for _, tool in ipairs(b.tools or {}) do registrations[tool.name] = copy(tool) end
  end
  if b.kind == provider_protocol.generate.kind or b.kind == 'mag.execute' or b.kind == 'action.request'
      or b.kind == 'chat.tool.permission_request' then
    effects[b.kind] = (effects[b.kind] or 0) + 1
  end
  if mode == 'live' and b.kind == loop_protocol.request_completed.kind then
    inspect()
  elseif mode ~= 'live' and b.kind == loop_protocol.ready.kind then
    inspect()
    nefor.engine.shutdown { code = 0, reason = 'passive actor observation complete', grace_ms = 100 }
  end
end)
