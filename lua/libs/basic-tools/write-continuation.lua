-- Own the correlation from gate assessment to ordered MAG dispatch. Only the
-- lines between the plugin and its owning actor carry the backend's handle and
-- target. `send_line(line)` writes one request line and returns whether it was
-- queued; the plugin answers a request with `{ id, output | error }`.
local M = {}

function M.new(name, options, send_line)
  local outer, assessment, executing = {}, {}, {}
  local backend_live, gate_live, mag_live = false, true, true
  local function send(operation, fields)
    fields.operation = 'write.' .. operation
    return send_line(fields)
  end

  local function discard(entry)
    outer[entry.outer], assessment[entry.id] = nil, nil
    if not entry.call.settled() then entry.source.cancel { id = entry.id } end
    if backend_live then
      local ok, fault = send('discard', { id = entry.id })
      if not ok then
        nefor.log.warn('Write preparation could not be released; restart the session', {
          id = entry.id, code = fault.code, error = fault.message,
        })
      end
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
      local ok, fault = send('prepare', { id = call.id, args = args, cwd = options.cwd })
      if not ok then
        outer[id], assessment[call.id] = nil, nil
        call.err('Write preparation refused: ' .. fault.message)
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
    local ok, fault = send('execute', { id = entry.id, handle = entry.handle, args = args })
    if not ok then
      executing[entry.id] = nil
      discard(entry)
      call.err('Approved write refused: ' .. fault.message)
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

  function continuation.ready()
    backend_live = true
  end

  -- True when the line answers a write request, which this continuation owns.
  function continuation.ingress(line)
    local entry = assessment[line.id]
    if entry then
      if entry.phase ~= 'preparing' then return true end
      local output = line.output
      if type(output) ~= 'table' or type(output.handle) ~= 'string' or type(output.resolved) ~= 'string' then
        entry.call.err(line.error or 'Invalid write preparation response')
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
    end
    local call = executing[line.id]
    if call then
      executing[line.id] = nil
      if line.error then call.err(line.error) else call.ok(line.output) end
      return true
    end
    return false
  end

  return continuation
end

return M
