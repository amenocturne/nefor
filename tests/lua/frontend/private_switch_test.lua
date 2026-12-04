local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path
package.loaded["libs.chat.controller"] = {} -- This test exercises handoff effects only.
package.loaded["libs.chat.conversation_projection"] = {}
local chat = require('nefor.chat_protocol')
local function check(session_id, request_id)
  local other = {kind = 'emit', body = chat.surface_ready {}}
  local state = {gate_mode = 'auto'}
  local effects = {
    {kind = 'session_switch', session_id = session_id, request_id = request_id},
    other,
  }
  local update = require('chat.private_switch').wrap(function() return state, effects end, require('chat.slash'))
  local changed, sent = update({}, state)
  assert(changed == state and #sent == 2 and sent[2] == other)
  local handoff = sent[1].body.next_session
  assert(sent[1].kind == 'emit' and handoff.resume == session_id)
  assert(handoff.permission_mode == 'auto' and handoff.request_id == request_id)
end
check(nil, 'new')
check('chosen', 'resume')
