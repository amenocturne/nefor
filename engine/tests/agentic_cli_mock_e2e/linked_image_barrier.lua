-- Installed through the example's fixture hook at the session opening.
return function(fixture_phase, value)
if fixture_phase ~= 'session-opening' then return value end
local sessions_root = value.sessions_root
local sessions = { current_id = value.current_session_id }
local phase = value.session_id and 'cold' or 'live'
local event = require('core.event')
local envelope = require('core.envelope')
local read_mag = require('libs.mag-run-result').read
local read_action = require('libs.action-image').read
local json = nefor.json
local deliver, shutdown, example = nefor.engine.deliver, nefor.engine.shutdown, dispatch
local finish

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
local function tap(peer, payload)
  local ev = event.decode { payload = payload }
  local kind = ev and ev.kind or ''
  -- Executor instruction discovery looks up Git roots through Actions; that
  -- is not an effect of the reopened history.
  if ev and ev.body and ev.body.capability == 'git_worktree_root' then return end
  if kind:match('%.completion%.request$') or kind:match('%.capability%.invoke$')
      or kind:match('%.tool%.invoke$') or kind:match('%.tool%.prepare$')
      or kind:match('permission_request$') or kind == 'tool.file_allowed' then
    write('linked-ingress.jsonl', json.encode { phase = phase, peer = peer, payload = payload } .. '\n', 'ab')
  end
end
function nefor.engine.deliver(peer, payload)
  local sent = deliver(peer, payload)
  tap(peer, payload)
  return sent
end
-- Actions deliver a native invoke with a drain registration.
local deliver_action = nefor.engine.deliver_action
if deliver_action then
  function nefor.engine.deliver_action(peer, scope, payload)
    local sent = deliver_action(peer, scope, payload)
    tap(peer, payload)
    return sent
  end
end

local function assert_duplicate_request(rows, terminal, reference)
  local request
  for i = 1, terminal - 1 do
    local ev = event.decode(rows[i])
    if ev and ev.kind == 'action.request' and ev.body.operation == 'read_image' then
      assert(not request, 'expected a single source request')
      request = i
    end
  end
  local probe = {}
  for i = 1, terminal do probe[i] = rows[i] end
  local duplicate = json.decode(json.encode(rows[assert(request)]))
  table.insert(probe, request, duplicate)

  local _, mag_error = read_mag(probe, terminal + 1)
  local _, action_error = read_action(probe, terminal + 1, reference)
  local expected = 'duplicate image reference evidence'
  assert(mag_error and mag_error:find(expected, 1, true), mag_error)
  assert(action_error and action_error:find(expected, 1, true), action_error)

  duplicate.target = 'private-peer'
  assert(read_mag(probe, terminal + 1))
  assert(read_action(probe, terminal + 1, reference))
end

local function inspect(rows, probe_duplicates)
  local results = {}
  for i = 1, #rows do
    local ev = event.decode(rows[i])
    if ev and ev.kind == 'mag.run_result' and ev.body.image_references then
      local mag, mag_error = read_mag(rows, i)
      local reference = ev.body.result.value.results[1].output
      if probe_duplicates then assert_duplicate_request(rows, i, reference) end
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
  local report = { disk = inspect(rows), bus = inspect(log, phase == 'live') }
  for i = 1, #log do assert(json.encode(log[i]) == bus[i], 'reader mutated the bus') end
  assert(read(transcript) == disk, 'reader rewrote the transcript')
  write('linked-' .. phase .. '-bus.jsonl', bus_before)
  write('linked-' .. phase .. '-disk.jsonl', disk)
  write('linked-' .. phase .. '-read.json', json.encode(report))
end

-- The CLI has already flushed. Capture the prefix at dispatch, then honor
-- its original shutdown; only the test runner can open the next engine.
function nefor.engine.shutdown(opts)
  if opts.reason == 'CLI request success' then
    finish = opts
    envelope.emit_as('linked-fixture', nil, { kind = 'fixture.linked_cli_flushed' })
    return
  end
  return shutdown(opts)
end

function dispatch(log)
  example(log)
  if finish then
    local opts = finish
    finish = nil
    snapshot(log)
    shutdown(opts)
  end
end
return value
end
