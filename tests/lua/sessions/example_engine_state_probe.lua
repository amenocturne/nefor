-- Loaded only by a disposable copy of the example configuration. These
-- handles observe the actual owners; none rebuilds a second view from disk.
local mode = assert(os.getenv('NEFOR_TEST_FILE_ONLY_PHASE'))
local actor = require('core.actor')
local event = require('core.event')
local replay = require('libs.sessions.replay').reader()
local loop_protocol = require('nefor.agentic_loop_protocol')
local provider_protocol = require('nefor.provider_protocol')
local tool_protocol = require('nefor.tool_protocol')
local emit = require('core.envelope').emit_as
local providers = require('libs.compositors.provider')
local provider_history = require('libs.provider-history')
local copy = require('nefor.json_copy').copy
local actors, physical, history = {}, {}, {}
local registrations, effects, lead_hosts = {}, {}, {}
local provider_at_probe = {}
local resume_ready, lead_ready, probe_sent = false, false, false
local finish_observation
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
  if spec then
    history[name] = assert(latest_history, 'provider did not create its own fold')
    local to_plugin = spec.to_plugin
    spec.to_plugin = function(envs)
      if mode == 'live' then return to_plugin(envs) end
      local forwarded, saw_probe = {}, false
      for _, env in ipairs(envs) do
        if probe_sent and not env.replay and env.from == 'fixture'
            and type(env.body) == 'table' and env.body.kind == 'fixture.observe_provider_prefix' then
          saw_probe = true
        else
          forwarded[#forwarded + 1] = env
        end
      end
      if #forwarded > 0 then to_plugin(forwarded) end
      if saw_probe and not provider_at_probe[name] then
        provider_at_probe[name] = true
        for peer in pairs(history) do if not provider_at_probe[peer] then return end end
        nefor.engine.defer(finish_observation)
      end
    end
  end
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
    provider_contexts = local_context, effects = effects, lead_hosts = lead_hosts }), '\n'))
  assert(f:close())
end

finish_observation = function()
  inspect()
  nefor.engine.shutdown { code = 0, reason = 'passive actor observation complete', grace_ms = 100 }
end

local function probe_when_ready()
  if mode == 'live' or probe_sent or not resume_ready or not lead_ready
      or not registrations.read_file or not registrations['mag-apply'] or not registrations.skill then return end
  probe_sent = true
  emit('fixture', nil, { kind = 'fixture.observe_provider_prefix' })
end

nefor.bus.on_event('*', function(row)
  local decoded = event.decode(row)
  if not decoded or replay(row, decoded.decoded) then return end
  local b = decoded.body
  if b.kind == tool_protocol.registered.kind and decoded.decoded.from == 'tool-gate' then
    registrations = {}
    for _, tool in ipairs(b.tools or {}) do registrations[tool.name] = copy(tool) end
  elseif b.kind == 'mag.run_started' and b.principal == 'lead' and lead_hosts[b.run_id] then
    lead_ready = true
  elseif b.kind == loop_protocol.ready.kind then
    resume_ready = true
  end
  if b.kind == 'mag.execute' and decoded.decoded.from == 'agentic-loop'
      and b.principal == 'lead' and type(b.host_binding) == 'string' and not b.parent_run_id then
    lead_hosts[b.run_id] = true -- The newly started idle lead, not replayed work.
  elseif b.kind == provider_protocol.generate.kind or b.kind == 'mag.execute' or b.kind == 'mag.apply'
      or b.kind == 'mag.host.input' or b.kind == 'action.request' or b.kind == 'chat.tool.permission_request' then
    effects[b.kind] = (effects[b.kind] or 0) + 1
  end
  if mode == 'live' and b.kind == loop_protocol.request_completed.kind then inspect() end
  probe_when_ready()
end)
