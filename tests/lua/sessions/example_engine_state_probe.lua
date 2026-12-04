-- Loaded only by a disposable copy of the example configuration. These
-- handles observe the actual owners; none rebuilds a second view from disk.
local mode = assert(os.getenv('NEFOR_TEST_FILE_ONLY_PHASE'))
local actor = require('core.actor')
local event = require('core.event')
local frames = require('libs.sessions.replay')
local replay = frames.reader()
local sessions = require('nefor.session_protocol')
local chat = require('nefor.chat_protocol')
local conversation_protocol = require('nefor.conversation_protocol')
local loop_protocol = require('nefor.agentic_loop_protocol')
local provider_protocol = require('nefor.provider_protocol')
local tool_protocol = require('nefor.tool_protocol')
local emit = require('core.envelope').emit_as
local providers = require('libs.compositors.provider')
local provider_history = require('libs.provider-history')
local copy = require('nefor.json_copy').copy
local actors, physical, history = {}, {}, {}
local registrations, effects, lead_hosts = {}, {}, {}
local native_work = {}
local provider_at_probe = {}
local resume_ready, lead_ready, probe_sent = false, false, false
local opening, opened, ready, expected_opening
local effects_at_submission
local finish_observation
local context_request_id, manager_reply, rewind_sequence
local submitted = 0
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
local deliver = nefor.engine.deliver
nefor.engine.deliver = function(peer, payload)
  local env = nefor.json.decode(payload)
  local kind = type(env.body) == 'table' and env.body.kind
  if type(kind) == 'string' and (kind:match('%.completion%.request$') or kind:match('%.compact%.request$')
      or kind == tool_protocol.capability_invoke.kind or tool_protocol.has_addressed_kind(kind, tool_protocol.capability_invoke)
      or tool_protocol.has_addressed_kind(kind, tool_protocol.invoke) or kind == tool_protocol.invoke.kind) then
    native_work[kind] = (native_work[kind] or 0) + 1
  end
  return deliver(peer, payload)
end

local function query_context(label)
  manager_reply = nil
  context_request_id = label .. ':' .. assert(actors.sessions.producer_id())
  emit('fixture', 'conversation-manager', conversation_protocol.context_request {
    request_id = context_request_id, scope = 'active_lead',
  })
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
      to_plugin(envs)
      if mode == 'live' then return end
      local saw_probe = false
      for _, env in ipairs(envs) do
        if probe_sent and not env.replay and env.from == 'fixture'
            and type(env.body) == 'table' and env.body.kind == 'fixture.observe_provider_prefix' then
          saw_probe = true
        end
      end
      if saw_probe and not provider_at_probe[name] then
        provider_at_probe[name] = true
        for peer in pairs(history) do if not provider_at_probe[peer] then return end end
        nefor.engine.defer(function()
          query_context('fixture.context')
        end)
      end
    end
  end
  return spec, err
end

local function inspect(path)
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
  local f = assert(io.open(path or 'actor-observation.json', 'w'))
  assert(f:write(nefor.json.encode({ session_id = recorder.current_id(), producer_id = recorder.producer_id(),
    actors = roster, native_peers = physical, source_tools = source_tools, registrations = registrations,
    manager = { active = active, conversations = conversations }, loop = { history = loop.history(), selection = loop.model_snapshot() },
    manager_reply = manager_reply, provider_contexts = local_context, effects = effects, lead_hosts = lead_hosts, submitted = submitted, effects_at_submission = effects_at_submission,
    from_import = opening and opening.from_import == true, native_work = native_work, rewind_sequence = rewind_sequence }), '\n'))
  assert(f:close())
end

finish_observation = function()
  if mode == 'rewind' and rewind_sequence then
    inspect('actor-after-rewind.json')
    emit('fixture', 'sessions', sessions.flush_requested { request_id = 'fixture.rewind.flush' })
    return
  end
  inspect()
  if mode == 'rewind' then
    local manager = actors['conversation-manager']._internals
    local active = assert(manager.active_conversation_id())
    local projection = assert(manager.reader():conversation(active))
    local target
    for _, message in ipairs(projection.messages) do
      if message.role == 'user' then target = message end
    end
    emit('fixture', 'conversation-manager', conversation_protocol.rewind_request {
      request_id = 'fixture.rewind', conversation_id = active, expected_head = projection.history_head,
      message_id = assert(target).id,
    })
    return
  end
  if mode == 'continue' then
    ready = true
    emit('fixture', nil, { kind = 'fixture.owners_observed' })
    return
  end
  nefor.engine.shutdown { code = 0, reason = 'passive actor observation complete', grace_ms = 100 }
end

-- Keep the real CLI (including its request correlation and recorder flush).
-- The fixture adds a read-only observation to its existing readiness check.
if mode == 'continue' then
  local cli = require('libs.cli')
  local start_cli = cli.start
  cli.start = function(opts)
    local is_ready = opts.is_ready
    opts.is_ready = function() return ready == true and is_ready() end
    return start_cli(opts)
  end
end

local function probe_when_ready()
  if mode == 'live' or probe_sent or not opened or resume_ready ~= opening.session_id or not lead_ready
      or not registrations.read_file or not registrations['mag-apply'] or not registrations.skill then return end
  probe_sent = true
  emit('fixture', nil, { kind = 'fixture.observe_provider_prefix' })
end

nefor.bus.on_event('*', function(row)
  local decoded = event.decode(row)
  if not decoded or replay(row, decoded.decoded) then return end
  local b = decoded.body
  local control = frames.bus_control(row, decoded.decoded)
  if control == sessions.session_start.kind and b.from_resume and frames.same_opening(expected_opening, b) then
    opening, opened, resume_ready = b, false, false
  elseif control == sessions.resume_ended.kind and frames.same_opening(opening, b) then
    opened = true
  end
  if context_request_id and b.request_id == context_request_id and decoded.decoded.from == 'conversation-manager'
      and (b.kind == conversation_protocol.context_snapshot.kind or b.kind == conversation_protocol.query_rejected.kind) then
    assert(not manager_reply, 'duplicate reply to fresh context request')
    manager_reply = copy(b)
    nefor.engine.defer(finish_observation)
  end
  if mode == 'rewind' and b.request_id == 'fixture.rewind' and decoded.decoded.from == 'conversation-manager' then
    if b.kind == conversation_protocol.rewind_rejected.kind then
      nefor.engine.shutdown { code = 1, reason = 'fixture rewind rejected: ' .. tostring(b.code), grace_ms = 100 }
    elseif b.kind == conversation_protocol.rewind_committed.kind then
      rewind_sequence = assert(b.sequence)
      nefor.engine.defer(function() query_context('fixture.rewound-context') end)
    end
  elseif mode == 'rewind' and b.kind == sessions.flush_done.kind and b.request_id == 'fixture.rewind.flush'
      and decoded.decoded.from == 'sessions' and b.producer_id == actors.sessions.producer_id()
      and b.session_id == opening.session_id then
    nefor.engine.shutdown { code = b.error and 1 or 0, reason = b.error and b.error.message or 'fixture rewind flushed', grace_ms = 100 }
  end
  if b.kind == tool_protocol.registered.kind and decoded.decoded.from == 'tool-gate' then
    registrations = {}
    for _, tool in ipairs(b.tools or {}) do registrations[tool.name] = copy(tool) end
  elseif b.kind == 'mag.run_started' and b.principal == 'lead' and lead_hosts[b.run_id] then
    lead_ready = true
  elseif b.kind == loop_protocol.ready.kind and decoded.decoded.from == 'engine' then
    resume_ready = b.session_id
  elseif b.kind == chat.submitted.kind and decoded.decoded.from == 'cli' then
    submitted = submitted + 1
    if submitted == 1 then effects_at_submission = copy(effects) end
  end
  if b.kind == 'mag.execute' and decoded.decoded.from == 'agentic-loop'
      and b.principal == 'lead' and type(b.host_binding) == 'string' and not b.parent_run_id then
    lead_hosts[b.run_id] = true -- The newly started idle lead, not replayed work.
  elseif b.kind == provider_protocol.generate.kind or b.kind == 'mag.execute' or b.kind == 'mag.apply'
      or b.kind == 'mag.host.input' or b.kind == 'action.request' or b.kind == 'chat.tool.permission_request'
      or b.kind == tool_protocol.invoke.kind or b.kind == tool_protocol.capability_invoke.kind
      or tool_protocol.has_addressed_kind(b.kind, tool_protocol.prepare)
      or tool_protocol.has_addressed_kind(b.kind, tool_protocol.invoke) then
    effects[b.kind] = (effects[b.kind] or 0) + 1
  end
  if b.kind == loop_protocol.request_completed.kind then
    if mode == 'live' then inspect() end
    if mode == 'continue' then inspect('actor-after-turn.json') end
  end
  probe_when_ready()
end)

return function(expected) expected_opening = expected end
