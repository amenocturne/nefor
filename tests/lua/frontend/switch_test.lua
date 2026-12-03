local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. package.path
package.loaded['nefor.session_protocol'] = {
  flush_requested = function(body) body.kind = 'flush'; return body end,
}
local on_flushed, ack, requested, rejected
local effects = {}
local start = require('frontend.switch').install {
  check_resume = function(id) if id == 'missing' then return 'session not found' end end,
  reject = function(request, reason) rejected = request.resume .. ': ' .. reason end,
  on_flushed = function(f) on_flushed = f end,
  shutdown = function() effects[#effects + 1] = 'shutdown' end,
  new_id = function() return 'opening-flush' end,
  handoff = function(request, accepted) requested, ack = request, accepted end,
  publish = function(body) effects[#effects + 1] = body end,
}
start({resume = 'missing', permission_mode = 'auto'})
assert(rejected == 'missing: session not found' and requested == nil and #effects == 0)
start({resume = 'selected', permission_mode = 'auto'})
assert(requested.resume == 'selected' and requested.permission_mode == 'auto')
assert(#effects == 0)
on_flushed({request_id = 'unrelated'})
on_flushed({request_id = 'opening-flush'})
assert(#effects == 0)
ack()
assert(#effects == 1 and effects[1].kind == 'flush' and effects[1].request_id == 'opening-flush')
assert(effects[1].allow_empty_handoff == true)
on_flushed({request_id = 'opening-flush'})
on_flushed({request_id = 'opening-flush'})
assert(#effects == 2 and effects[2] == 'shutdown')
