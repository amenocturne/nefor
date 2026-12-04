-- Appended only to the fixture's copy of the stock example composition.
local emit = require('core.envelope').emit_as
local fixture, run = 'prepared-write-fixture', 'prepared-write-cutoff'
local started = false
nefor.bus.on_event('*', function(row)
  local ok, env = pcall(nefor.json.decode, row.payload)
  if not ok or type(env.body) ~= 'table' then return end
  local b = env.body
  assert(not (b.kind == 'mag.diagnostic' and b.diagnostic.reason == 'prepared_write_cutoff'),
    'private receipt reached ordinary dispatch')
  if b.kind == 'tool.register' and not started then
    for _, tool in ipairs(b.tools) do
      if tool.name == 'write_file' then
        started = true
        if os.getenv('FIXTURE_COMMIT') == '1' then
          -- Exercise Sessions' normal first-submit writer activation without
          -- submitting another turn to the mock provider.
          emit(fixture, 'sessions', {kind = 'chat.input.submit', submission_id = 'commit-writer'})
        end
        emit(fixture, nil, {kind = 'mag.load', id = run, source_dir = nefor.engine.cwd(),
          entry = 'program.mag', module_roots = MAG_MODULE_ROOTS})
        break
      end
    end
  elseif b.kind == 'mag.loaded' and (b.id == run or b.in_reply_to == run) then
    local profile = {provider = 'mock-plugin', model = 'mock-model', compaction_policy = {kind = 'Disabled'}}
    emit(fixture, nil, {kind = 'mag.execute', id = run, run_id = run, run_name = run,
      session_id = active_session, principal = 'lead', artifact = b.artifact,
      model_snapshot = {provider = profile.provider, model = profile.model,
        compaction_policy = profile.compaction_policy, profiles = {worker = profile}}})
  elseif b.kind == 'chat.tool.permission_request' then
    emit(fixture, nil, {kind = 'tool.permission_response', id = b.id, decision = 'approve',
      args = {path = 'edited.txt', old_string = 'seed', new_string = 'seed+edited'}})
  end
end)

local function shutdown()
  nefor.engine.shutdown {code = 0, reason = 'prepared-write physical witness',
    grace_ms = assert(tonumber(os.getenv('FIXTURE_GRACE_MS')))}
end

if os.getenv('FIXTURE_LIVE') == '1' then
  nefor.bus.on_event('*', function(row)
    local ok, env = pcall(nefor.json.decode, row.payload)
    if not ok or env.from ~= 'mag' or type(env.body) ~= 'table' then return end
    if env.body.kind == 'mag.run_complete' and env.body.run_id == run then
      -- The controller has seen the real owner ACK, and decides whether
      -- the transport forwards it before or after shutdown acceptance.
      local proceed
      local until_time = os.time() + 5
      repeat proceed = io.open('shutdown', 'rb') until proceed or os.time() >= until_time
      assert(proceed, 'controller did not authorize shutdown')
      proceed:close()
      shutdown()
    end
  end)
else
  local deliver = assert(nefor.engine.deliver_prepared_write)
  nefor.engine.deliver_prepared_write = function(peer, scope)
    local result = deliver(peer, scope)
    -- The peer can finish on the other side of the broker while this actor waits.
    -- Do not request cutoff until the unmodified native line is held outside ingress.
    local held
    local until_time = os.time() + 5
    repeat held = io.open('held', 'rb') until held or os.time() >= until_time
    assert(held, 'native write did not produce a held terminal')
    held:close()
    shutdown()
    return result
  end
end
