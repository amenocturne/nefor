local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. package.path
local json = {
  encode = function(frame) return frame.event or frame.next_session.resume end,
  decode = function(line) return line == 'accepted' and { accepted = true } or { input = line } end,
}
local receive, closed, delivered, failure, written
local accepting = true
local checked
nefor = { json = json, engine = { check_frame = function(line)
  checked = line
  if line == 'éééé\n' then return nil, { message = 'injected native rejection' } end
  return true
end }, process = { connect_unix_lines = function(channel, on_line, on_closed)
  assert(channel == '/socket')
  receive, closed = on_line, on_closed
  return function(line) written = line; return accepting, 'closed' end
end } }
local connector = require('frontend.connector').open('/socket', function(frame)
  delivered = frame.input
end, function(err) failure = err end)
connector.send({ event = 'display' })
assert(written == 'display\n' and checked == written and failure == nil)
local ok, err = connector.send({event = 'éééé'})
assert(not ok and err:find('injected native rejection', 1, true) and written == 'display\n')
receive('input')
assert(delivered == 'input')
local acknowledged = false
connector.handoff({ resume = 'chosen' }, function() acknowledged = true end)
assert(written == 'chosen\n' and not acknowledged)
receive('accepted')
assert(acknowledged and delivered == 'input')
accepting = false
local closed_ok, closed_err = connector.send({ event = 'display' })
assert(not closed_ok and closed_err:find('closed', 1, true))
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
