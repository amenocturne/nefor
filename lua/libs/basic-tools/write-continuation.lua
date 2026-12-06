-- Own the correlation from gate assessment to ordered MAG dispatch. Only the
-- engine's direct plugin transport carries the backend's handle and target.
--
-- With `drain`, an approved write that completes after the executor's cutoff
-- still reaches MAG's slot: the engine captures the backend's result on the
-- connection it was delivered on, hands it back here, and forwards one record
-- request to MAG, whose run-stamped diagnostic is then stored unchanged.
local M = {}

function M.new(name, options, lost, drain)
  local outer, assessment, executing, draining = {}, {}, {}, {}
  local backend_live, gate_live, mag_live = false, true, true
  local owner = name .. '.write'
  drain = drain == true and nefor.engine.watch_reply ~= nil and nefor.engine.on_action_drain_terminal ~= nil
  local function encode(fields)
    return nefor.json.encode { type = 'event', from = name, ts = nefor.engine.now(), body = fields }
  end
  local function send(kind, fields)
    fields.kind = name .. '.write.' .. kind
    return pcall(function() nefor.engine.deliver(name, encode(fields)) end)
  end

  -- The diagnostic MAG authors for this slot, matched only by exact fields.
  local function diagnostic_watch(id, invocation)
    local slot = type(invocation) == 'table' and invocation.tool_slot
    if type(slot) ~= 'table' or type(invocation.run_id) ~= 'string' or type(invocation.actor_id) ~= 'string'
        or type(slot.firing_id) ~= 'string' or math.type(slot.index) ~= 'integer' then return nil end
    return { owner = owner, id = id .. '/recorded', drain = true, matches = {
      { pointer = '/kind', value = 'mag.diagnostic' },
      { pointer = '/run_id', value = invocation.run_id },
      { pointer = '/from', value = invocation.actor_id },
      { pointer = '/diagnostic/reason', value = 'prepared_write_cutoff' },
      { pointer = '/diagnostic/firing_id', value = slot.firing_id },
      { pointer = '/diagnostic/slots/0/index', value = slot.index },
    } }
  end

  local function retire(id)
    local entry = draining[id]
    if not entry then return end
    draining[id] = nil
    pcall(nefor.engine.retire_action, name, id)
    pcall(nefor.engine.retire_action, 'mag', entry.watch)
  end

  if drain then
    nefor.engine.on_action_drain_terminal(owner, function(id, peer, line)
      local ok, frame = pcall(nefor.json.decode, line)
      local body = ok and type(frame) == 'table' and frame.body
      if type(body) ~= 'table' then return end
      if peer == 'mag' then
        -- MAG's own diagnostic for a slot we forwarded: keep it verbatim.
        return function() end
      end
      local entry = draining[id]
      if peer ~= name or not entry or body.id ~= id or body.error ~= nil
          or type(body.output) ~= 'string' or body.output == '' then return end
      draining[id] = nil
      return nil, nil, { watch = entry.watch, payload = nefor.json.encode {
        type = 'event', from = name, ts = nefor.engine.now(), body = {
          kind = 'mag.record_prepared_write', invocation = entry.invocation,
          assessment = id, output = body.output,
        },
      } }
    end)
  end

  local function discard(entry)
    outer[entry.outer], assessment[entry.id] = nil, nil
    if not entry.call.settled() then entry.source.cancel { id = entry.id } end
    if backend_live and not send('discard', { id = entry.id }) then
      lost(name, 'Write preparation could not be released; restart the session')
    end
  end

  local continuation = {}
  function continuation.assess(args, call, source, decide)
    local id = call.request.file_approval_id
    if type(id) ~= 'string' then
      call.err('write_file requires ordered file approval')
    elseif not backend_live or not gate_live or not mag_live then
      call.err('Write preparation service unavailable')
    elseif outer[id] then
      call.err('Duplicate write preparation')
    else
      local entry = { id = call.id, outer = id, call = call, source = source, decide = decide, phase = 'preparing' }
      outer[id], assessment[call.id] = entry, entry
      if not send('prepare', { id = call.id, args = args, cwd = options.cwd }) then
        outer[id], assessment[call.id] = nil, nil
        call.err('Write preparation could not be delivered')
      end
    end
    return require('libs.tool').deferred
  end

  function continuation.owns_assessment(id)
    return assessment[id] ~= nil
  end

  function continuation.allowed(id)
    local entry = outer[id]
    if entry and entry.phase == 'prepared' then entry.phase = 'allowed' end
  end

  function continuation.terminal(id)
    local entry = outer[id]
    if entry and entry.phase ~= 'allowed' then discard(entry) end
  end

  function continuation.abandon(id)
    local entry = outer[id]
    if entry then discard(entry) end
  end

  function continuation.execute(call, args)
    local entry = outer[call.id]
    if not entry or entry.phase ~= 'allowed' or not backend_live
        or call.request.preparation_id ~= entry.id then
      call.err('Approved write preparation unavailable')
      return
    end
    outer[entry.outer], assessment[entry.id] = nil, nil
    entry.source.cancel { id = entry.id }
    executing[entry.id] = call
    local request = call.request
    local watch = drain and request.subscribed == true and diagnostic_watch(entry.id, request.invocation)
    local delivered
    if watch and pcall(nefor.engine.watch_reply, 'mag', watch) then
      draining[entry.id] = { invocation = request.invocation, watch = watch.id }
      local fields = { kind = name .. '.write.execute', id = entry.id, handle = entry.handle, args = args }
      delivered = pcall(nefor.engine.deliver_action, name, { owner = owner, id = entry.id, drain = true,
        matches = { { pointer = '/kind', value = name .. '.write.result' },
                    { pointer = '/id', value = entry.id } } }, encode(fields))
      if not delivered then retire(entry.id) end
    else
      delivered = send('execute', { id = entry.id, handle = entry.handle, args = args })
    end
    if not delivered then
      executing[entry.id] = nil
      discard(entry)
      call.err('Approved write could not be delivered; prior effects are unknown')
    end
  end

  function continuation.loss(peer, gate)
    if peer == name then
      backend_live = false
      for _, entry in pairs(outer) do discard(entry) end
      -- MAG already receives ordered backend loss, after any earlier result.
      for id, call in pairs(executing) do
        executing[id] = nil
        retire(id)
        call.err('Write service unavailable; prior effects are unknown')
      end
    elseif peer == gate or peer == 'mag' then
      if peer == gate then gate_live = false else mag_live = false end
      for _, entry in pairs(outer) do
        if not mag_live or entry.phase ~= 'allowed' then discard(entry) end
      end
    end
  end

  function continuation.ingress(body)
    if body.kind == name .. '.hello' then backend_live = true end
    if body.kind == name .. '.write.prepared' then
      local entry = assessment[body.id]
      if not entry or entry.phase ~= 'preparing' then return true end
      local output = body.output
      if type(output) ~= 'table' or type(output.handle) ~= 'string' or type(output.resolved) ~= 'string' then
        entry.call.err(body.error or 'Invalid write preparation response')
        discard(entry)
        return true
      end
      entry.phase, entry.handle = 'prepared', output.handle
      local ok, decision, reason = pcall(entry.decide, output.resolved)
      if ok then entry.call.decided(decision, reason)
      else
        entry.call.err('Could not judge prepared write destination')
        discard(entry)
      end
      return true
    elseif body.kind == name .. '.write.result' then
      local call = executing[body.id]
      if call then
        executing[body.id] = nil
        if body.error then call.err(body.error) else call.ok(body.output) end
      end
      -- Handled live: the tool result now carries it to MAG, so nothing is left to drain.
      retire(body.id)
      return true
    end
    return false
  end

  return continuation
end

return M
