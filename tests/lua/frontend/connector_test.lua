local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. package.path
local json = {
  encode = function(frame)
    if frame.invalid then return nil, 'encoding failed' end
    return frame.event or frame.next_session.resume
  end,
  decode = function(line) return line == 'accepted' and { accepted = true } or { input = line } end,
}
local receive, closed, delivered, failure, written
local enqueue_error
nefor = { json = json, process = { connect_unix_lines = function(channel, on_line, on_closed)
  assert(channel == '/socket')
  receive, closed = on_line, on_closed
  return function(line)
    written = line
    if enqueue_error then return false, enqueue_error end
    return true
  end
end } }
local connector = require('frontend.connector').open('/socket', function(frame)
  delivered = frame.input
end, function(err) failure = err end)
assert(connector.send({ event = 'display' }))
assert(written == 'display\n' and failure == nil)
local ok, err = connector.send({ invalid = true })
assert(not ok and err == 'Cannot encode TUI frame: encoding failed' and written == 'display\n')
enqueue_error = 'line refused'
ok, err = connector.send({ event = 'éééé' })
assert(not ok and err == 'Cannot send to the TUI connector: line refused' and written == 'éééé\n')
enqueue_error = nil
receive('input')
assert(delivered == 'input')
local acknowledged = false
connector.handoff({ resume = 'chosen' }, function() acknowledged = true end)
assert(written == 'chosen\n' and not acknowledged)
receive('accepted')
assert(acknowledged and delivered == 'input')
enqueue_error = 'socket closed'
local closed_ok, closed_err = connector.send({ event = 'display' })
assert(not closed_ok and closed_err == 'Cannot send to the TUI connector: socket closed')
connector.handoff({ resume = 'closed' }, function() error('unsent handoff acknowledged') end)
assert(failure == closed_err)
receive('accepted')
closed('peer closed')
assert(failure:find('peer closed', 1, true))

-- With a `lost` callback the channel closing goes there, not to `failed`:
-- the wrapper or the TUI is gone, which the frontend treats as a stop intent.
local lost
failure = nil
require('frontend.connector').open('/socket', function() end,
  function(message) failure = message end, function(reason) lost = reason end)
closed('peer closed')
assert(lost:find('peer closed', 1, true) and failure == nil)
