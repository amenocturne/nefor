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
local function fixture(mode, omit_block)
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
  fact('created', { provenance = { surface = 'lead', provider = 'fixture', model = 'fixture' } })
  if mode ~= 'selection' and mode ~= 'discard' then fact('active_selected') end
  fact('turn_started', { turn_id = 'turn-1', run_id = 'lead-host' })
  text('first', 'user', 'first prompt', 'turn-1', true)
  text('assistant', 'assistant', 'partial answer', 'turn-1', false)
  if mode == 'selection' or mode == 'discard' then fact('active_selected') end
  if mode == 'tools' or mode == 'partial-tool' then
    fact('tool_exchange_started', { message_id = 'assistant', exchange_id = 'saved-exchange' })
    fact('tool_call_completed', { exchange_id = 'saved-exchange',
      call = { id = 'saved-call', name = 'read_file', arguments = { path = 'README.md' } } })
    if mode == 'tools' then
      fact('tool_result_recorded', { exchange_id = 'saved-exchange', result = 'saved tool result' })
    end
  end
  saved(rows, 'lead-workflow', receipt('wrong-source'), 'nefor-tui')
  saved(rows, 'engine', receipt('wrong-target'), 'other-tui')
  saved(rows, 'engine', receipt('unaddressed'))
  saved(rows, 'engine', receipt('wrong-origin'), 'nefor-tui', 'plugin')
  saved(rows, 'engine', { kind = 'mag.run_result', result = 'never inspect a raw terminal' }, 'nefor-tui')
  if not omit_block then saved(rows, 'engine', receipt('actual'), 'nefor-tui') end
  if mode == 'partial-tool' then
    fact('message_interrupted', { message_id = 'assistant' })
  elseif mode ~= 'unfinished' then
    fact('message_interrupted', { message_id = 'assistant', visibility = mode == 'discard' and 'discarded' or nil })
    if mode == 'selection' then text('later-assistant', 'assistant', 'another round', 'turn-1', true) end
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
  local final = store:peek('lead')
  if mode == 'notice' then
    fact('context_notice_appended', { notice_id = 'diagnostic', message_id = 'diagnostic-message',
      text = 'not a transcript message', provider = 'fixture', model = 'fixture',
      epoch_id = manager.domain.policy_state(final).epoch_id, history_id = final.head,
      expected_watermark = final.last_sequence, milestone_percent = 50, measured_percent = 60,
      total_tokens = 60, regular_window = 100 })
    final = store:peek('lead')
  end
  return rows, final.head
end

local function restore(mode, omit_block)
  local rows, final_head = fixture(mode, omit_block)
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
  return state, table.concat(placement, ' | '), blocks, update, final_head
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
state, order = restore('selection')
assert(order == 'first prompt | partial answer | another round | graph:actual | recorded interruption | next prompt', order)

local baseline = restore('tools', true)
local function tool_entry(screen, id)
  for _, e in ipairs(screen.entries) do if e.kind == 'tool_call' and e.id == id then return e end end
end
assert(tool_entry(baseline, 'saved-exchange').raw_number == 1)
local update
state, order, blocks, update = restore('tools')
assert(blocks.actual and order:find('graph:actual', 1, true))
local restored_tool = assert(tool_entry(state, 'saved-exchange'))
assert(restored_tool.raw_number == 1 and restored_tool.output == 'saved tool result')
state = update({ kind = conversation.projection_delta.kind, conversation_id = 'lead',
  change = { kind = 'tool_call_completed', exchange = { id = 'live-exchange', name = 'read_file', arguments = {} } } }, state)
assert(tool_entry(state, 'live-exchange').raw_number == 2, 'new tool must not reuse restored /raw 1')

state, order = restore('discard')
assert(order == 'first prompt | graph:actual | recorded interruption | next prompt', order)
state, order, blocks, update = restore('partial-tool')
assert(order == 'first prompt | partial answer | graph:actual', order)
local unsettled = assert(tool_entry(state, 'saved-exchange'))
assert(unsettled.output == nil and not unsettled.error, 'no invented tool outcome in an unfinished saved prefix')
local live = receipt('after-reopen')
live._event_source = 'engine'
state = update(live, state)
assert(state.entries[#state.entries].run_id == 'after-reopen' and not state.pending_graph_results,
  'an unsettled restored tool must not buffer a new live result')
for _, change in ipairs { { kind = 'turn_started', turn_id = 'fresh-turn' },
    { kind = 'turn_interrupted', turn_id = 'fresh-turn', terminal = { reason = 'new interruption' } } } do
  state = update({ kind = conversation.projection_delta.kind, conversation_id = 'lead', change = change }, state)
end
assert(tool_entry(state, 'saved-exchange').output == nil, 'a later live turn must not invent an old tool outcome')

local final_head
state, order, blocks, update, final_head = restore('notice')
assert(blocks.actual and not order:find('not a transcript message', 1, true))
assert(manager.domain.equal(state.conversation_projection.history_head, final_head), 'rewind must retain the actual canonical head')
print('graph_result_reopen: recorded boundaries, atomic adoption, unfinished turn, rewind, tools and active selection passed')
