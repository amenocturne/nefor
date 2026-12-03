local event = require('core.event')
local envelope = require('core.envelope')
local session = require('nefor.session_protocol')
local read_mag = require('libs.mag-run-result').read
local read_action = require('libs.action-image').read
local json = nefor.json
local cold = startup.session_id ~= nil
local phase = cold and 'cold' or 'live'
local deliver, shutdown, example = nefor.engine.deliver, nefor.engine.shutdown, dispatch
local request_id = 'linked-image-reopen'
local finish, hwm = nil, 0

local function write(path, bytes, mode)
  local fh = assert(io.open(path, mode or 'wb'))
  assert(fh:write(bytes))
  assert(fh:close())
end

local function read(path)
  local fh = assert(io.open(path, 'rb'))
  local bytes = assert(fh:read('*a'))
  assert(fh:close())
  return bytes
end

-- Tap actual process delivery, not the pre-routing bus (which also contains
-- replay copies). Forward the exact line and keep the original return value.
function nefor.engine.deliver(peer, payload)
  local sent = deliver(peer, payload)
  local ev = event.decode { payload = payload }
  local kind = ev and ev.kind or ''
  if kind:match('%.completion%.request$') or kind:match('%.capability%.invoke$')
      or kind:match('%.tool%.invoke$') or kind:match('%.tool%.prepare$')
      or kind:match('permission_request$') or kind == 'tool.file_allowed' then
    write('linked-ingress.jsonl', json.encode { phase = phase, peer = peer, payload = payload } .. '\n', 'ab')
  end
  return sent
end

local function inspect(rows)
  local results = {}
  for i = 1, #rows do
    local ev = event.decode(rows[i])
    if ev and ev.kind == 'mag.run_result' and ev.body.image_references then
      local mag, mag_error = read_mag(rows, i)
      local reference = ev.body.result.value.results[1].output
      local action, action_error = read_action(rows, i, reference)
      local after, after_error = read_action(rows, #rows + 1, reference)
      results[#results + 1] = { index = i, mag = mag, mag_error = mag_error,
        action = action, action_error = action_error, after = after, after_error = after_error }
    end
  end
  return results
end

local function snapshot(log)
  local transcript = sessions_root .. '/' .. assert(sessions.current_id()) .. '.jsonl'
  local disk = read(transcript)
  local rows, bus = {}, {}
  for line in disk:gmatch('[^\n]+') do rows[#rows + 1] = json.decode(line) end
  for i = 1, #log do bus[i] = json.encode(log[i]) end
  local bus_before = table.concat(bus, '\n') .. '\n'
  local report = { disk = inspect(rows), bus = inspect(log) }
  for i = 1, #log do assert(json.encode(log[i]) == bus[i], 'reader mutated the bus') end
  assert(read(transcript) == disk, 'reader rewrote the transcript')
  write('linked-' .. phase .. '-bus.jsonl', bus_before)
  write('linked-' .. phase .. '-disk.jsonl', disk)
  write('linked-' .. phase .. '-read.json', json.encode(report))
end

-- The real CLI has settled and flushed. Retain the engine only to request
-- one cooperative reopen; do not retain an in-flight workflow or alter routing.
function nefor.engine.shutdown(opts)
  if opts.reason == 'CLI request success' then
    finish = opts
    envelope.emit_as('linked-fixture', nil, { kind = 'fixture.linked_cli_flushed' })
    return
  end
  return shutdown(opts)
end

function dispatch(log)
  local tail = #log
  example(log)
  for i = hwm + 1, tail do
    local ev = event.decode(log[i])
    if ev and phase == 'resume' and ev.body.request_id == request_id then
      if ev.kind == session.resume_ended.kind then
        envelope.emit_as('linked-fixture', nil, session.flush_requested { request_id = request_id })
      elseif ev.kind == session.flush_done.kind then
        assert(not ev.body.error, ev.body.error)
        snapshot(log)
        shutdown { code = 0, reason = 'linked image reopen flushed', grace_ms = 2000 }
      end
    end
  end
  hwm = tail
  if finish then
    local opts = finish
    finish = nil
    snapshot(log)
    if cold then return shutdown(opts) end
    write('witness.png', 'replacement, not the settled PNG')
    local id = assert(sessions.current_id())
    phase = 'resume'
    envelope.emit_as('linked-fixture', nil, session.resume_requested { session_id = id, request_id = request_id })
  end
end
