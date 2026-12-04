-- Own the correlation from gate assessment to ordered MAG dispatch. Only the
-- engine's direct plugin transport carries the backend's handle and target.
local M = {}

function M.new(name, options, lost)
  local outer, assessment, executing = {}, {}, {}
  local backend_live, gate_live, mag_live = false, true, true
  local detached_stock = name == 'basic-tools' and nefor.engine.deliver_prepared_write ~= nil
  local function send(kind, fields)
    if detached_stock then
      if kind == 'prepare' then
        return pcall(nefor.engine.prepare_write, name, {
          assessment = fields.id, args = fields.args, cwd = fields.cwd,
        })
      elseif kind == 'discard' then
        return pcall(nefor.engine.discard_write, name, fields.id)
      end
    end
    fields.kind = name .. '.write.' .. kind
    return pcall(function()
      nefor.engine.deliver(name, nefor.json.encode {
        type = 'event', from = name, ts = nefor.engine.now(), body = fields,
      })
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
    local delivered
    if detached_stock then
      delivered = pcall(nefor.engine.deliver_prepared_write, name, {
        sequence = request.sequence, invocation = request.invocation, subscribed = request.subscribed == true,
        assessment = entry.id, handle = entry.handle, args = args,
      })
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
      return true
    end
    return false
  end

  return continuation
end

return M
