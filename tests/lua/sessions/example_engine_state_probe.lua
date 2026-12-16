-- Loaded only by a disposable copy of the example configuration. These
-- handles observe the actual owners; none rebuilds a second view from disk.
local mode = assert(os.getenv('NEFOR_TEST_FILE_ONLY_PHASE'))
local compact = mode:match('^compact%-') ~= nil
local compact_live = mode == 'compact-live'
local continuing = mode == 'continue' or mode == 'compact-continue' or mode == 'edited-continue'
local editing = mode == 'rewind-edit'
local rewind = mode == 'rewind' or editing
local edited = editing or mode:match('^edited%-') ~= nil
local edit_id = 'fixture.edited-sibling'
local edit_settled = false
local seed_id, tail_id = 'fixture.compact.seed', 'fixture.compact.tail'
local tail_settled = false
local compaction_sequence, accepted_id
local actor = require('core.actor')
local event = require('core.event')
local frames = require('libs.sessions.replay')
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
local effects_at_submission, native_work_at_submission
local finish_observation
local context_request_id, manager_reply, rewind_sequence
local submitted = 0
local constructed_histories = {}
local loop_projection
if compact or edited then
  local projection = require('libs.agentic-loop.conversation_projection')
  local new = projection.new
  projection.new = function(...)
    loop_projection = new(...)
    return loop_projection
  end
end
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
  -- git-worktree and basic-tools take their own request lines. Instruction
  -- discovery looks up the Git root at every opening; that is not an effect
  -- of the history being reopened. Cancels and prepared-write traffic are not
  -- counted.
  if (peer == 'git-worktree' or peer == 'basic-tools') and env.operation ~= 'git_worktree_root'
      and env.operation ~= 'capability.cancel' and not tostring(env.operation):match('^write%.') then
    native_work[peer] = (native_work[peer] or 0) + 1
  end
  if type(kind) == 'string' and (kind:match('%.completion%.request$') or kind:match('%.compact%.request$') or kind:match('%.chat%.compact$')
      or kind == tool_protocol.capability_invoke.kind or tool_protocol.has_addressed_kind(kind, tool_protocol.capability_invoke)
      or tool_protocol.has_addressed_kind(kind, tool_protocol.invoke) or kind == tool_protocol.invoke.kind) then
    native_work[kind] = (native_work[kind] or 0) + 1
  end
  if mode == 'compact-continue' and kind == 'mock-plugin.completion.request' then
    local f = assert(io.open('actor-native-request.jsonl', 'a'))
    assert(f:write(payload, '\n'))
    assert(f:close())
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
  local reader = new_history(...)
  constructed_histories[reader] = true
  return reader
end
local spawn_provider = providers.spawn_spec
providers.spawn_spec = function(name, command, options)
  local spec, err = spawn_provider(name, command, options)
  if spec then
    local reader = options.conversations
    assert(constructed_histories[reader], 'provider did not receive a distinct private fold')
    constructed_histories[reader] = nil
    history[name] = reader
    local to_plugin = spec.to_plugin
    spec.to_plugin = function(envs)
      to_plugin(envs)
      if mode == 'live' then return end
      local saw_probe = false
      for _, env in ipairs(envs) do
        if probe_sent and env.from == 'fixture'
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
  local loop_view = { history = loop.history(), selection = loop.model_snapshot() }
  if compact then
    assert(loop_projection:id() == active)
    loop_view.watermark = loop_projection:sequence()
    local folded = assert(loop_projection:folded(active))
    loop_view.compaction = require('libs.conversation-manager.projection').context(folded).compaction
  end
  if edited then
    assert(loop_projection:id() == active)
    local folded = assert(loop_projection:folded(active))
    loop_view.watermark = loop_projection:sequence()
    loop_view.history_head = folded.head
    loop_view.pending_edit = folded.pending_edit
    loop_view.history_index = {}
    for _, message in ipairs(folded.messages) do
      loop_view.history_index[message.id] = message.history_id
    end
  end
  local f = assert(io.open(path or 'actor-observation.json', 'w'))
  assert(f:write(nefor.json.encode({ session_id = recorder.current_id(), producer_id = recorder.producer_id(),
    actors = roster, native_peers = physical, source_tools = source_tools, registrations = registrations,
    manager = { active = active, conversations = conversations }, loop = loop_view, compaction_sequence = compaction_sequence,
    manager_reply = manager_reply, provider_contexts = local_context, effects = effects, lead_hosts = lead_hosts, submitted = submitted, effects_at_submission = effects_at_submission,
    native_work_at_submission = native_work_at_submission, from_import = opening and opening.from_import == true, native_work = native_work, rewind_sequence = rewind_sequence }), '\n'))
  assert(f:close())
end

finish_observation = function()
  if rewind and rewind_sequence then
    if editing and edit_settled then
      inspect('actor-after-edit.json')
    else
      inspect('actor-after-rewind.json')
      if editing then
        emit('cli', nil, chat.submitted { submission_id = edit_id, text = assert(os.getenv('NEFOR_TEST_EDIT_PROMPT')) })
        return
      end
    end
    emit('fixture', 'sessions', sessions.flush_requested { request_id = 'fixture.rewind.flush' })
    return
  end
  inspect()
  if compact_live then
    emit('fixture', 'sessions', sessions.flush_requested { request_id = 'fixture.compact.flush' })
    return
  end
  if rewind then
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
  if continuing then
    ready = true
    emit('fixture', nil, { kind = 'fixture.owners_observed' })
    return
  end
  nefor.engine.exit(0)
end

if compact_live then
  -- The normal CLI exits after its answer. Keep its readiness gate but leave
  -- the process open for a real manual compaction and correlated flush.
  require('libs.cli').start = function(opts)
    local live_session_id
    nefor.bus.on_event(sessions.session_start.kind, function(entry, before_attachment)
      local incoming = not before_attachment and event.decode(entry)
      if not incoming or frames.bus_control(entry, incoming.decoded) ~= sessions.session_start.kind then return end
      local body = incoming.body
      if not body.from_resume and type(body.session_id) == 'string' then
        live_session_id = body.session_id
      end
    end)
    local readiness = opts.readiness
    readiness.is_ready = function() return live_session_id ~= nil and opts.is_ready() end
    readiness.on_ready = function()
      emit('cli', nil, chat.submitted { text = opts.prompt, submission_id = seed_id })
    end
    readiness.on_error = function(message)
      io.stderr:write(tostring(message) .. "\n"); nefor.engine.exit(1)
    end
    require('libs.startup-readiness').wait(readiness)
    return seed_id
  end
elseif continuing then
  -- Delay the real CLI until the passive observation is complete.
  local cli = require('libs.cli')
  local start_cli = cli.start
  cli.start = function(opts)
    local is_ready = opts.is_ready
    opts.is_ready = function() return ready == true and is_ready() end
    return start_cli(opts)
  end
end

local function probe_when_ready()
  if mode == 'live' or probe_sent or not lead_ready
      or not registrations.read_file or not registrations['mag-apply'] or not registrations.skill then return end
  if compact_live then
    if not tail_settled then return end
  elseif not opened or resume_ready ~= opening.session_id then return end
  probe_sent = true
  emit('fixture', nil, { kind = 'fixture.observe_provider_prefix' })
end

nefor.bus.on_event('*', function(row)
  local decoded = event.decode(row)
  if not decoded or row.historical then return end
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
  if rewind and b.request_id == 'fixture.rewind' and decoded.decoded.from == 'conversation-manager' then
    if b.kind == conversation_protocol.rewind_rejected.kind then
      io.stderr:write(tostring('fixture rewind rejected: ' .. tostring(b.code)) .. "\n"); nefor.engine.exit(1)
    elseif b.kind == conversation_protocol.rewind_committed.kind then
      rewind_sequence = assert(b.sequence)
      nefor.engine.defer(function() query_context('fixture.rewound-context') end)
    end
  elseif rewind and b.kind == sessions.flush_done.kind and b.request_id == 'fixture.rewind.flush'
      and decoded.decoded.from == 'sessions' and b.producer_id == actors.sessions.producer_id()
      and b.session_id == opening.session_id then
    io.stderr:write(tostring(b.error and b.error.message or 'fixture rewind flushed') .. "\n"); nefor.engine.exit(b.error and 1 or 0)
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
    if submitted == 1 then
      effects_at_submission = copy(effects)
      native_work_at_submission = copy(native_work)
    end
  end
  if b.kind == 'mag.execute' and decoded.decoded.from == 'agentic-loop'
      and b.principal == 'lead' and type(b.host_binding) == 'string' and not b.parent_run_id then
    lead_hosts[b.run_id] = true -- The newly started idle lead, not replayed work.
  elseif b.kind == provider_protocol.generate.kind or b.kind == 'mag.execute' or b.kind == 'mag.apply'
      or b.kind == 'mag.host.input' or b.kind == 'chat.tool.permission_request'
      -- Instruction discovery's Git root lookups go through Actions under the executor.
      or (b.kind == 'action.request' and b.operation ~= 'git_worktree_root')
      or b.kind == tool_protocol.invoke.kind or b.kind == tool_protocol.capability_invoke.kind
      or tool_protocol.has_addressed_kind(b.kind, tool_protocol.prepare)
      or tool_protocol.has_addressed_kind(b.kind, tool_protocol.invoke) then
    effects[b.kind] = (effects[b.kind] or 0) + 1
  end
  if compact_live then
    local sender = decoded.decoded.from
    local fact = sender == 'conversation-manager' and b.kind == 'conversation.fact.recorded' and b.event
    if fact and fact.kind == 'context_compaction_requested' then
      accepted_id = fact.request_id
    elseif fact and fact.kind == 'context_compaction_failed' then
      io.stderr:write(tostring(nefor.json.encode(fact.error)) .. "\n"); nefor.engine.exit(1)
    elseif fact and fact.kind == 'context_compaction_completed' then
      assert(accepted_id and fact.request_id == accepted_id)
      compaction_sequence = assert(fact.sequence)
      nefor.engine.defer(function()
        emit('cli', nil, chat.submitted { text = assert(os.getenv('NEFOR_TEST_COMPACTION_TAIL')), submission_id = tail_id })
      end)
    elseif b.kind == loop_protocol.request_completed.kind and b.request_id == seed_id then
      assert(b.status == 'success' and b.answer == 'mock answer', nefor.json.encode(b))
      emit('fixture', nil, chat.compaction_requested { trigger = 'manual' })
    elseif b.kind == loop_protocol.request_completed.kind and b.request_id == tail_id then
      assert(b.status == 'success' and compaction_sequence, nefor.json.encode(b))
      tail_settled = true
    elseif b.kind == chat.compaction_failed.kind then
      io.stderr:write(tostring(tostring(b.message)) .. "\n"); nefor.engine.exit(1)
    elseif b.kind == sessions.flush_done.kind and b.request_id == 'fixture.compact.flush'
        and sender == 'sessions' and b.producer_id == actors.sessions.producer_id()
        and b.session_id == actors.sessions.current_id() then
      io.stderr:write(tostring(b.error and b.error.message or 'checkpoint flushed') .. "\n"); nefor.engine.exit(b.error and 1 or 0)
    end
  end
  if b.kind == loop_protocol.request_completed.kind then
    if editing and b.request_id == edit_id and decoded.decoded.from == 'engine' and b.session_id == opening.session_id then
      assert(b.status == 'success', nefor.json.encode(b))
      edit_settled = true
      nefor.engine.defer(function() query_context('fixture.edited-context') end)
    end
    if mode == 'live' then inspect() end
    if continuing then inspect('actor-after-turn.json') end
  end
  probe_when_ready()
end)

return function(expected) expected_opening = expected end
