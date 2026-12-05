local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path

local payloads = {}
nefor = { json = { decode = function(payload) return assert(payloads[tonumber(payload)], payload) end } }
tui = { now_ms = function() return 0 end }
package.preload['nefor-tui'] = function()
  return { widget = {}, util = assert(loadfile(root .. '/plugins/nefor-tui/lua/util.lua'))() }
end
local manager = require('libs.conversation-manager')
local conversation = require('nefor.conversation_protocol')
local session = require('nefor.session_protocol')
local chat = require('nefor.chat_protocol')
local prepare = require('frontend.cold_open').prepare
local controller = require('libs.chat.controller')
local dispatch = require('libs.chat.dispatch')
local private_switch = require('chat.private_switch')
local slash = require('chat.slash')

local identity = { session_id = 'saved', producer_id = 'recorder', request_id = 'request', resume_id = 'resume' }
local function frame(from, body)
  return { type = 'event', from = from, ts = 'stamp', body = body }
end
local function saved(rows, from, body, target, origin)
  payloads[#payloads + 1] = frame(from, body)
  rows[#rows + 1] = { origin = origin or 'step', target = target,
    historical = true, payload = tostring(#payloads) }
end
local function receipt(id)
  return chat.graph_result_appended { run_id = id, run_name = 'saved workflow', status = 'success',
    invocation_label = 'Saved invocation', invocation_kind = 'workflow',
    nodes = { { id = 'node-1', role = 'llm', last_tool_args = 'not display data' } },
    duration_ms = 25, output = 'output_path: /unused/result.output', result = 'never on the display wire' }
end
local function fixture(mode)
  local rows, store = {}, manager.new()
  local function fact(kind, fields)
    local value = fields or {}
    value.kind, value.event_id, value.conversation_id = kind, 'event-' .. (#rows + 1), 'lead'
    local ok, err, _, event = store:append(value)
    assert(ok, err and err.code)
    saved(rows, 'conversation-manager', conversation.fact_recorded { session_id = 'saved', event = event })
  end
  local function text(id, role, content, turn_id, complete)
    fact('message_started', { message_id = id, role = role, turn_id = turn_id })
    fact('content_chunk_appended', { message_id = id, chunk = { kind = 'text', data = content } })
    if complete then fact('message_completed', { message_id = id }) end
  end
  fact('created', { provenance = { surface = 'lead' } })
  fact('active_selected')
  fact('turn_started', { turn_id = 'turn-1', run_id = 'lead-host' })
  text('first', 'user', 'first prompt', 'turn-1', true)
  text('assistant', 'assistant', 'partial answer', 'turn-1', false)
  saved(rows, 'lead-workflow', receipt('wrong-source'), 'nefor-tui')
  saved(rows, 'engine', receipt('wrong-target'), 'other-tui')
  saved(rows, 'engine', receipt('unaddressed'))
  saved(rows, 'engine', receipt('wrong-origin'), 'nefor-tui', 'plugin')
  saved(rows, 'engine', { kind = 'mag.run_result', result = 'never inspect a raw terminal' }, 'nefor-tui')
  saved(rows, 'engine', receipt('actual'), 'nefor-tui')
  if mode ~= 'unfinished' then
    fact('message_interrupted', { message_id = 'assistant' })
    fact('turn_interrupted', { turn_id = 'turn-1', run_id = 'lead-host', detail = { reason = 'recorded interruption' } })
    if mode == 'rewound' then
      local branch = store:peek('lead')
      local first = require('libs.conversation-manager.projection').transcript(branch).messages[1]
      fact('rewind_committed', { target_history_id = first.history_id, expected_head = branch.head })
      saved(rows, 'engine', receipt('after-rewind'), 'nefor-tui')
    end
    fact('turn_started', { turn_id = 'turn-2', run_id = 'lead-host' })
    text('next', 'user', 'next prompt', 'turn-2', true)
    fact('turn_completed', { turn_id = 'turn-2', run_id = 'lead-host' })
  end
  return rows
end

local function restore(mode)
  local rows = fixture(mode)
  local start = session.session_start(identity); start.from_resume = true
  local done = session.resume_ended(identity); done.replayed = #rows
  local admitted = 0
  local update = private_switch.wrap(controller.build { handler_groups = {
    dispatch.group('submit probe', { ['input.submit'] = function(_, state)
      admitted = admitted + 1; return state, {}
    end }),
  } }, slash)
  local frames = {}
  local send = assert(prepare(rows, frame('sessions', start), frame('sessions', done), nil, function(value) return value end))
  assert(send(function(value) frames[#frames + 1] = value; return true end))
  local state = { entries = {}, runs = {}, usage = {}, input_value = '' }
  for index, value in ipairs(frames) do
    local msg = { _event_source = value.from }
    for key, field in pairs(value.body) do msg[key] = field end
    local effects
    state, effects = update(msg, state)
    assert(#effects == 0, 'restore must be display-only')
    assert(value.body.result == nil, 'raw workflow result must not reach the TUI')
    if value.body.kind == chat.graph_result_appended.kind then
      assert(value.body.nodes[1].last_tool_args == nil, 'only rendered node fields cross the restore wire')
    end
    if index < #frames then
      assert(state.resume_opening and #state.entries == 0, 'no partial restore may become visible')
      state, effects = update({ kind = 'input.submit', value = 'too early' }, state)
      assert(admitted == 0 and #effects == 0)
    end
  end
  local placement, blocks = {}, {}
  for _, e in ipairs(state.entries) do
    if e.kind == 'graph_result' then
      assert(not blocks[e.run_id], 'duplicate block')
      blocks[e.run_id] = e
      placement[#placement + 1] = 'graph:' .. e.run_id
    elseif e.text and e.text ~= '' then placement[#placement + 1] = e.text end
  end
  return state, table.concat(placement, ' | '), blocks
end

local state, order, blocks = restore('interrupted')
assert(order == 'first prompt | partial answer | graph:actual | recorded interruption | next prompt', order)
local block = assert(blocks.actual)
assert(block.output == 'output_path: /unused/result.output' and block.duration_ms == 25)
assert(block.invocation_label == 'Saved invocation' and block.nodes[1].id == 'node-1')
assert(not state.pending and not state.in_flight and not state.active_turn_id)
state, order = restore('unfinished')
assert(order == 'first prompt | partial answer | graph:actual', order)
assert(not state.pending and not state.in_flight and not state.active_turn_id)
state, order = restore('rewound')
assert(order == 'graph:after-rewind | next prompt', order)
assert(state.input_value == '', 'reopen must not invent or resubmit a draft')
print('graph_result_reopen: recorded boundaries, atomic adoption, unfinished turn and rewind passed')
