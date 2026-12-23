-- A saved session whose rows can't be put together says why, and leaves only
-- quitting.
local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path
nefor = { json = {}, engine = {} }
tui = { now_ms = function() return 0 end }
require('frontend.chat.history').load = function() return {} end
local chat = require('nefor.chat_protocol')
local conversation = require('nefor.conversation_protocol')
local messages = require('frontend.chat.opening_messages')

for _, in_order in ipairs { false, true } do
  local spec = require('frontend.chat.init').new({},
    { operation = 'resume', session_id = 'saved', request_id = 'request' })
  local state = spec.initial_state
  local function step(message)
    local effects
    state, effects = spec.update(state, message)
    return effects
  end
  local frames = {}
  local function save(body) frames[#frames + 1] = { body = body } end
  if in_order then save { kind = messages.saved_in_order } end
  save(conversation.fact_recorded { event = { kind = 'created', event_id = 'e1', conversation_id = 'c', sequence = 1,
    provenance = {} } })
  assert(state.opening and #state.entries == 0, 'nothing shows before the whole session is read')
  save(conversation.fact_recorded { event = { kind = 'active_selected', event_id = 'e3', conversation_id = 'c', sequence = 3 } })
  step { kind = messages.saved_conversation, frames = frames, session_id = "saved" }
  assert(not state.opening and #state.entries == 1)
  assert(state.entries[1].title == 'Session switch failed')
  assert(state.entries[1].message:find('Cannot restore conversation:', 1, true))
  local shown = state
  step { kind = messages.saved_runs, runs = { { run_id = 'mag-run-1', run_name = 'n', status = 'success', nodes = {} } } }
  step(chat.graph_result_appended { run_id = 'mag-run-2' })
  assert(state == shown, 'a half-read session takes nothing more')
  assert(#step { kind = 'input.submit', value = 'hello' } == 0 and #step { kind = 'input.submit', value = '/new' } == 0)
  assert(state == shown)
  local effects = step { kind = 'input.submit', value = '/quit' }
  assert(#effects == 1 and effects[1].kind == 'exit')
end
