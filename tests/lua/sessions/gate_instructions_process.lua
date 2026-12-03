local lua_root = assert(os.getenv('FIXTURE_LUA_ROOT'))
local gate_root = lua_root .. '/../plugins/tool-gate/lua'
package.path = lua_root .. '/?.lua;' .. lua_root .. '/?/init.lua;' .. gate_root .. '/?.lua;' .. gate_root .. '/?/init.lua;' .. package.path
local phase = assert(os.getenv('FIXTURE_PHASE'))
local restored = os.getenv('FIXTURE_SESSION_ID')
local actor, ncp = require('core.actor'), require('core.ncp')
local emit = require('core.envelope').emit_as
local event = require('core.event')
local session_protocol = require('nefor.session_protocol')
local session_module = require('libs.sessions')
local manager = require('libs.conversation-manager.runtime')
local replay = require('libs.sessions.replay')
local history = replay.reader()
local data = nefor.fs.data_root()
local root = nefor.engine.cwd()
local sessions = assert(session_module.new { root = data .. '/sessions' })
local ready, opened, asked = false, false, false
local opening = { session_id = restored, producer_id = sessions.producer_id(), request_id = 'probe-open',
  resume_id = restored and session_module.new_resume_id() }
local retry = { session_id = restored, producer_id = opening.producer_id, request_id = 'probe-retry',
  resume_id = restored and session_module.new_resume_id() }
local wrong_request = 'not-this-opening'
local checkpoints = {}
local gate_name = 'tool-gate'
local tool_kind = gate_name .. '.tool.invoke'
local retry_path = root .. '/AGENTS.md'
local function probe_read(label)
  local run = 'probe-' .. label
  local id = run .. '/read'
  emit('mag', nil, { kind = 'mag.run_started', run_id = run, run_name = 'lead',
    session_id = sessions.current_id(), scope = run, principal = 'lead' })
  emit('mag', nil, { kind = tool_kind, id = id, from = 'lead.run-tool', name = 'read_file',
    invocation = { session_id = sessions.current_id(), run_id = run, run_scope = run,
      actor_id = 'lead.run-tool', capability_id = id, principal = 'lead' },
    args = { path = retry_path } })
end
local failed, retry_open
local function probe_failed_if_ready()
  if not failed or not ready then return end
  failed = false
  probe_read('failed')
  emit('fixture', nil, { kind = 'fixture.check_failed_probe' })
end
local instructions_lib = require('libs.instruction-files')
local new_instructions = instructions_lib.new
local owned_instructions
-- Capture the exact helper belonging to the gate. Do not construct another
-- fold to inspect the saved file.
instructions_lib.new = function(...)
  owned_instructions = new_instructions(...)
  return owned_instructions
end
local gate = assert(require('libs.compositors.tools').gate_spec(gate_name, {
  '/bin/sh', '-c', [=[
    printf '%s\n' '{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}'
    IFS= read -r line || exit 1
    printf '%s\n' '{"type":"event","body":{"kind":"fixture.gate_ready"}}'
    while IFS= read -r line; do :; done
  ]=],
}, { instruction_cwd = root }))
instructions_lib.new = new_instructions
assert(owned_instructions)

local function assert_empty(label)
  local state = owned_instructions._state('lead:' .. restored)
  assert(next(state.read_files) == nil and next(state.reminded_scopes) == nil, label)
  checkpoints[label] = true
end

local function wrong_control(make, activation)
  emit('sessions', nil, make { session_id = restored, producer_id = opening.producer_id,
    request_id = wrong_request, resume_id = activation.resume_id, from_resume = true,
    operation = 'resume', message = 'wrong opening', replayed = 0 })
end

if phase == 'cold' then
  local seed_log = nefor.engine.seed_log
  nefor.engine.seed_log = function(rows)
    seed_log(rows)
    -- This same-session, same-producer start did not seed the prefix.
    wrong_control(session_protocol.session_start, opening)
    wrong_control(session_protocol.resume_ended, opening)
  end
elseif phase == 'retry' then
  local raw_send, raw_open = nefor.engine.send, io.open
  local path = data .. '/sessions/' .. restored .. '.jsonl'
  local fail_seek, reject_acquisition = false, false
  io.open = function(name, mode)
    if name == path and mode == 'r' and reject_acquisition then return nil, 'fixture reader unavailable' end
    local file, err = raw_open(name, mode)
    if not file or name ~= path or mode ~= 'r' then return file, err end
    return {
      seek = function(_, ...)
        if fail_seek then return nil, 'fixture replay seek failed after a chunk' end
        return file:seek(...)
      end,
      read = function(_, ...) return file:read(...) end,
      close = function() return file:close() end,
    }
  end
  local first_chunk = {}
  nefor.engine.send = function(payload, target)
    local env = nefor.json.decode(payload)
    local body = env.body
    if env.from == 'sessions' and body.kind == session_protocol.replay_end.kind
        and not first_chunk[body.resume_id] then
      first_chunk[body.resume_id] = true
      if replay.same_opening(opening, body) then
        -- This row is in the failed frame only, never in the saved prefix.
        emit(gate_name, nil, { kind = 'tool.instruction.memory_recorded', session_id = restored,
          observation = 'read', path = '/failed-frame/AGENTS.md' })
        raw_send(payload, target)
        wrong_control(session_protocol.resume_ended, opening)
        fail_seek = true
        return
      elseif replay.same_opening(retry, body) then
        raw_send(payload, target)
        wrong_control(session_protocol.transition_failed, retry)
        reject_acquisition = true
        assert(not sessions.resume(restored, false, wrong_request, retry.resume_id))
        -- Even a rejected acquisition with identical IDs did not activate.
        assert(not sessions.resume(restored, false, retry.request_id, retry.resume_id))
        reject_acquisition = false
        return
      end
    end
    return raw_send(payload, target)
  end
  local resume = sessions.resume
  retry_open = function()
    fail_seek = false
    assert(resume(restored, false, retry.request_id, retry.resume_id) == restored)
  end
  -- React only after the actual recorder failure has reached the gate.
  local receive = gate.receive_msg
  gate.receive_msg = function(entry, ...)
    receive(entry, ...)
    local decoded = event.decode(entry)
    if not decoded or replay.bus_control(entry, decoded.decoded) ~= session_protocol.transition_failed.kind then return end
    local body = decoded.body
    if replay.retires_opening(opening, body) then
      assert(body.message:find('fixture replay seek failed', 1, true) and sessions.current_id() == restored)
      assert_empty('post_activation_failure')
      failed = true
      probe_failed_if_ready()
    elseif body.before_activation == true and body.resume_id == retry.resume_id then
      assert(sessions.current_id() == restored and body.message:find('fixture reader unavailable', 1, true))
      assert_empty(body.request_id == retry.request_id and 'same_id_acquisition_failure' or 'other_acquisition_failure')
    elseif body.request_id == wrong_request and body.resume_id == retry.resume_id then
      assert_empty('wrong_failure')
    end
  end
end

local native_calls, notices = 0, 0
local native_deliver = nefor.engine.deliver
nefor.engine.deliver = function(peer, payload)
  local decoded = nefor.json.decode(payload)
  if peer == gate_name and decoded.body.kind == tool_kind then native_calls = native_calls + 1 end
  return native_deliver(peer, payload)
end

local before_retry_probe
local failed_probe_checked = false
local function inspect(log)
  if phase ~= 'retry' and not asked then return end
  for _, row in ipairs(log) do
    local decoded = not row.historical and event.decode(row)
    local kind = decoded and decoded.body.kind
    if kind == 'fixture.check_failed_probe' and not failed_probe_checked then
      failed_probe_checked = true
      assert(native_calls == 1, 'failed probe reached the native gate via normal routing')
      checkpoints.failed_probe_unmarked = not owned_instructions._state('lead:' .. restored).read_files[retry_path]
      nefor.engine.defer(retry_open)
    elseif (kind == 'fixture.inspect_instructions' and asked and not before_retry_probe and decoded.body.phase == phase)
        or (kind == 'fixture.finish_retry_probe' and asked) then
      local state = owned_instructions._state('lead:' .. sessions.current_id())
      if phase == 'retry' and not before_retry_probe then
        -- Snapshot the restored marks before the positive control adds a new one.
        before_retry_probe = require('nefor.json_copy').copy(state)
        nefor.engine.defer(function()
          probe_read('retry')
          emit('fixture', nil, { kind = 'fixture.finish_retry_probe' })
        end)
        return
      end
      if phase == 'retry' then
        checkpoints.retry_probe_marked = state.read_files[retry_path] == true
        state = before_retry_probe
      end
      local out = assert(io.open(data .. '/observed.json', 'w'))
      out:write(nefor.json.encode({ session_id = sessions.current_id(), producer_id = sessions.producer_id(),
        reminders = state.reminded_scopes, reads = state.read_files, native_calls = native_calls, notices = notices,
        checkpoints = checkpoints }))
      out:close()
      asked = false
      nefor.engine.shutdown { code = 0, reason = 'instruction observation complete', grace_ms = 100 }
      return
    end
  end
end

local function advance()
  if asked or not opened or not ready then return end
  asked = true
  if phase == 'live' then
    emit('fixture', nil, { kind = 'chat.input.submit', text = 'open durable instruction witness' })
    emit('mag', nil, { kind = 'mag.run_started', run_id = 'lead-run', run_name = 'lead',
      session_id = sessions.current_id(), scope = 'probe', principal = 'lead' })
    emit('basic-tools', nil, { kind = gate_name .. '.tools.advertise', source = 'basic-tools',
      tools = {{ name = 'read_file', context = { folders = {{ from = 'file_path', arg = 'path' }} } }} })
    local id = 'probe/read'
    emit('fixture', nil, { kind = 'tool.instruction.memory_recorded', session_id = sessions.current_id(),
      observation = 'read', path = '/wrong-sender/AGENTS.md' })
    emit(gate_name, 'fixture-target', { kind = 'tool.instruction.memory_recorded', session_id = sessions.current_id(),
      observation = 'read', path = '/targeted/AGENTS.md' })
    emit('mag', nil, { kind = tool_kind, id = id, from = 'lead.run-tool', name = 'read_file',
      invocation = { session_id = sessions.current_id(), run_id = 'lead-run', run_scope = 'probe',
        actor_id = 'lead.run-tool', capability_id = id, principal = 'lead' },
      args = { path = root .. '/AGENTS.md' } })
  else
    emit('fixture', nil, { kind = 'fixture.inspect_instructions', phase = phase })
  end
end

function dispatch(log)
  ncp.dispatch(log, function(_, peer) return peer == gate_name end)
  inspect(log)
end
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch
actor.spawn(sessions)
actor.spawn(gate)
nefor.plugins.spawn { name = "fixture-target", command = { "/bin/cat" } }
actor.spawn { name = 'instruction-witness', receive_msg = function(entry)
  local decoded = event.decode(entry)
  if not decoded or history(entry, decoded.decoded) then return end
  local body = decoded.body
  if body.kind == 'fixture.gate_ready' and decoded.decoded.from == gate_name then
    ready = true
    probe_failed_if_ready()
    advance()
  elseif replay.bus_control(entry, decoded.decoded) == session_protocol.resume_ended.kind
      and body.request_id == wrong_request and body.producer_id == opening.producer_id then
    assert_empty('wrong_completion')
  elseif (replay.bus_control(entry, decoded.decoded) == session_protocol.resume_ended.kind
      and replay.same_opening(phase == 'retry' and retry or opening, body))
      or (phase == 'live' and replay.bus_control(entry, decoded.decoded) == session_protocol.session_start.kind) then
    opened = true
    advance()
  elseif body.kind == 'chat.instruction.notice' then
    notices = notices + 1
    if phase == 'live' then
      -- Keep the first frame nonterminal so the recorder can really fail in a continuation.
      for i = 1, 70 do emit('fixture', nil, { kind = 'fixture.padding', index = i }) end
      emit('fixture', nil, { kind = 'fixture.inspect_instructions', phase = phase })
    end
  end
end }
actor.install()
if phase == 'cold' then
  assert(sessions.init_import(restored, opening.request_id, opening.resume_id, manager.validate_import))
else
  assert(sessions.init(restored, opening.request_id, opening.resume_id))
end
