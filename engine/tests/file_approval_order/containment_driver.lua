return function(session, roots, gate, backend, trace_native_writes, registered)
  local emit = require('core.envelope').emit_as
  local run = 'containment-fixture'
  local function witness(fields)
    local f = assert(io.open('containment-trace.jsonl', 'a'))
    assert(f:write(nefor.json.encode(fields), '\n')); assert(f:close())
  end
  assert(os.getenv('PWD') ~= nefor.engine.cwd())
  trace_native_writes(backend, witness)
  local started, probe = false, false
  local function begin()
    if started then return end
    started = true
    emit(run, nil, require('nefor.chat_protocol').submitted {
      text = 'containment session seed', submission_id = 'containment-seed',
    })
    emit(run, nil, { kind = 'mag.load', id = run, source_dir = nefor.engine.cwd(),
      entry = 'file-containment.mag', module_roots = roots })
  end
  nefor.bus.on_event('*', function(entry)
    local env = nefor.json.decode(entry.payload)
    local b = env and env.body
    if not b then return end
    if b.kind == 'tool.register' and not started then
      for _, tool in ipairs(b.tools) do
        if tool.name == 'write_file' then
          begin()
          break
        end
      end
    elseif b.kind == 'mag.loaded' and (b.id == run or b.in_reply_to == run) then
      emit(run, nil, { kind = 'mag.execute', id = run, run_id = run, run_name = run,
        session_id = session, principal = 'lead', artifact = b.artifact,
        model_snapshot = { provider = 'mock-plugin', model = 'mock-model', compaction_policy = { kind = 'Disabled' },
        profiles = { worker = { provider = 'mock-plugin', model = 'mock-model', compaction_policy = { kind = 'Disabled' } } } } })
    elseif b.kind == 'mag.run_result' and b.run_id == run and not probe then
      probe = true
      witness { kind = b.kind, status = b.status, error = b.error }
      -- Deliberately invoke the gate's ReadOnly ceiling directly; the shipped
      -- toolset validator normally prevents this configuration reaching it.
      emit('mag', nil, { kind = gate .. '.tool.invoke', file_approval = 100000,
        id = 'readonly', name = 'write_file', approval_policy = 'ReadOnly',
        args = { path = 'readonly.txt', new_string = 'forbidden' } })
    elseif b.kind == 'tool.result' and b.id == 'readonly' and env.from == gate then
      witness { kind = 'readonly', error = b.error }
      emit(run, nil, { kind = 'containment.drained' })
    elseif b.kind == 'chat.tool.permission_request' or b.kind == 'actor.handler_failed' then
      witness { kind = b.kind }
    elseif b.kind == 'containment.drained' then
      assert(assert(io.open('probe-stop', 'w')):close())
    end
  end)
  if registered then
    begin()
  end
end
