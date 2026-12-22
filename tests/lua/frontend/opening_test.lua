-- A saved session whose rows can't be put together says why, and leaves only
-- quitting.
local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path
nefor = { json = {}, engine = {} }
tui = { now_ms = function() return 0 end, scroll_to = function() end, scroll_into_view = function() end }
require('frontend.chat.history').load = function() return {} end
local session = require('nefor.session_protocol')
local chat = require('nefor.chat_protocol')
local conversation = require('nefor.conversation_protocol')
local messages = require('frontend.chat.opening_messages')

for _, in_order in ipairs { false, true } do
  local spec = require('frontend.chat.init').new({ local_options = {} },
    { operation = 'resume', session_id = 'saved', request_id = 'request' })
  local state = spec.initial_state
  local function step(message)
    local effects
    state, effects = spec.update(state, message)
    return effects
  end
  step(session.session_start { session_id = 'saved', from_resume = true })
  if in_order then step { kind = messages.saved_in_order } end
  step(conversation.fact_recorded { event = { kind = 'created', event_id = 'e1', conversation_id = 'c', sequence = 1,
    provenance = {} } })
  assert(state.opening and #state.entries == 0, 'nothing shows before the whole session is read')
  step(conversation.fact_recorded { event = { kind = 'active_selected', event_id = 'e3', conversation_id = 'c', sequence = 3 } })
  assert(not state.opening and #state.entries == 1)
  assert(state.entries[1].title == 'Session switch failed')
  assert(state.entries[1].message:find('Cannot restore conversation:', 1, true))
  local shown = state
  step(session.resume_ended { session_id = 'saved', resume_id = 'resume' })
  step { kind = messages.saved_runs, runs = { { run_id = 'mag-run-1', run_name = 'n', status = 'success', nodes = {} } } }
  step(chat.graph_result_appended { run_id = 'mag-run-2' })
  assert(state == shown, 'a half-read session takes nothing more')
  assert(#step { kind = 'input.submit', value = 'hello' } == 0 and #step { kind = 'input.submit', value = '/new' } == 0)
  assert(state == shown)
  local effects = step { kind = 'input.submit', value = '/quit' }
  assert(#effects == 1 and effects[1].kind == 'exit')
end
