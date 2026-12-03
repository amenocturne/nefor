local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path
package.loaded["libs.chat.controller"] = {} -- This test exercises handoff effects only.
package.loaded["libs.chat.conversation_projection"] = {}
local session = require('nefor.session_protocol')
local chat = require('nefor.chat_protocol')
local function check(transition)
  local other = {kind = 'emit', body = chat.surface_ready {}}
  local state = {gate_mode = 'auto'}
  local effects = {
    {kind = 'send_to', target = 'engine', body = chat.interrupt_all {session_transition_request_id = transition.request_id}},
    {kind = 'send_to', target = 'engine', body = transition},
    other,
  }
  local update = require('chat.private_switch').wrap(function() return state, effects end)
  local changed, sent = update({}, state)
  assert(changed == state and #sent == 2 and sent[2] == other)
  local handoff = sent[1].body.next_session
  assert(sent[1].kind == 'emit' and handoff.resume == transition.session_id)
  assert(handoff.permission_mode == 'auto' and handoff.request_id == transition.request_id)
end
check(session.new_requested {request_id = 'new'})
check(session.resume_requested {request_id = 'resume', session_id = 'chosen'})
