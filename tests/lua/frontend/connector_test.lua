local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. package.path
local json = {
  encode = function(frame) return frame.event or frame.next_session.resume end,
  decode = function(line) return line == 'accepted' and { accepted = true } or { input = line } end,
}
local process, delivered, failure, written
local accepting = true
local checked
nefor = { json = json, engine = { check_frame = function(line)
  checked = line
  if line == 'éééé\n' then return nil, { message = 'injected native rejection' } end
  return true
end }, process = { spawn = function(spec)
  process = spec
  return { write_stdin = function(_, line) written = line; return accepting, 'closed' end }
end } }
local connector = require('frontend.connector').open('/bin/connector', '/socket', function(frame)
  delivered = frame.input
end, function(err) failure = err end)
assert(process.cmd == '/bin/connector' and process.args[1] == '/socket')
connector.send({ event = 'display' })
assert(written == 'display\n' and checked == written and failure == nil)
local ok, err = connector.send({event = 'éééé'})
assert(not ok and err:find('injected native rejection', 1, true) and written == 'display\n')
process.on_stdout('input')
assert(delivered == 'input')
local acknowledged = false
connector.handoff({ resume = 'chosen' }, function() acknowledged = true end)
assert(written == 'chosen\n' and not acknowledged)
process.on_stdout('accepted')
assert(acknowledged and delivered == 'input')
accepting = false
local closed_ok, closed_err = connector.send({ event = 'display' })
assert(not closed_ok and closed_err:find('closed', 1, true))
process.on_exit(1)
assert(failure:find('(1)', 1, true))
