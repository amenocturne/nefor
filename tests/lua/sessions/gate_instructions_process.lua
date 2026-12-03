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
local history = require('libs.sessions.replay').reader()
local data = nefor.fs.data_root()
local root = nefor.engine.cwd()
local sessions = assert(session_module.new { root = data .. '/sessions' })
local ready, opened, asked = false, false, false
local opening = restored and session_module.new_resume_id()
local gate_name = 'tool-gate'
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
    exec /bin/cat >/dev/null
  ]=],
}, { instruction_cwd = root }))
instructions_lib.new = new_instructions
assert(owned_instructions)

local tool_kind = gate_name .. '.tool.invoke'
local native_calls, notices = 0, 0
local native_deliver = nefor.engine.deliver
nefor.engine.deliver = function(peer, payload)
  local decoded = nefor.json.decode(payload)
  if peer == gate_name and decoded.body.kind == tool_kind then native_calls = native_calls + 1 end
  return native_deliver(peer, payload)
end

local function inspect(log)
  if not asked then return end
  for _, row in ipairs(log) do
    local decoded = not row.historical and event.decode(row)
    if decoded and decoded.body.kind == 'fixture.inspect_instructions' and decoded.body.phase == phase then
      local state = owned_instructions._state('lead:' .. sessions.current_id())
      local out = assert(io.open(data .. '/observed.json', 'w'))
      out:write(nefor.json.encode({ session_id = sessions.current_id(), producer_id = sessions.producer_id(),
        reminders = state.reminded_scopes, reads = state.read_files, native_calls = native_calls, notices = notices }))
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
    advance()
  elseif decoded.decoded.from == 'sessions' and (body.kind == session_protocol.resume_ended.kind
      or (phase == 'live' and body.kind == session_protocol.session_start.kind)) then
    opened = true
    advance()
  elseif body.kind == 'chat.instruction.notice' then
    notices = notices + 1
    if phase == 'live' then emit('fixture', nil, { kind = 'fixture.inspect_instructions', phase = phase }) end
  end
end }
actor.install()
if phase == 'cold' then
  assert(sessions.init_import(restored, 'probe-open', opening, manager.validate_import))
else
  assert(sessions.init(restored, 'probe-open', opening))
end
