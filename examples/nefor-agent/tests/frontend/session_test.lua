local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path

local payloads, outputs, bus, shutdowns, errors = {}, {}, {}, {}, {}
local fold, on_flush, on_stdout, connector_exit, write_error
local views, last_words
local function encode(value)
  payloads[#payloads + 1] = value
  return tostring(#payloads)
end
local function decode(payload) return assert(payloads[tonumber(payload)], payload) end
nefor = {
  json = { encode = encode, decode = decode, is_array = function() return false end },
  log = { error = function(message) errors[#errors + 1] = message end },
  engine = { check_frame = function() return true end, now = function() return 'now' end, send = function(payload, target)
    bus[#bus + 1] = { envelope = decode(payload), target = target }
  end },
  bus = {
    on_entry = function(f) fold = f end,
    on_event = function(kind, f) if kind == 'sessions.flush_done' then on_flush = f end end,
  },
  process = { connect_unix_lines = function(channel, receive, closed)
    assert(channel == 'channel')
    on_stdout, connector_exit = receive, closed
    return function(line)
      if write_error then return nil, 'broken pipe' end
      local frame = decode(line:sub(1, -2))
      if frame.next_session then
        outputs[#outputs + 1] = frame
      elseif frame.kind == 'close' then
        last_words = frame.message
      else
        assert(frame.kind == 'view')
        views[#views + 1] = frame.root
      end
      return true
    end
  end },
}
local example = require('frontend.session')
local sessions = require('nefor.session_protocol')
local chat = require('nefor.chat_protocol')
local messages = require('frontend.chat.opening_messages')
local graph = require('nefor.graph_protocol')
local conversation = require('nefor.conversation_protocol')
local approval = require('nefor.approval_protocol')
local preflights = {}
local validate = function() end
local on_open
local function install(resuming, current_id)
  write_error = nil
  outputs, bus, shutdowns, errors, preflights, views = {}, {}, {}, {}, {}, {}
  local frontend = example.new {
    chat = {
      initial_state = false,
      on_open = on_open,
      view = function(state) return { kind = 'text', content = tostring(state) } end,
      update = function(state, message, is_input)
        if is_input then
          if message.kind == 'fixture.switch' then
            return state, { { kind = 'switch_session', request = message.request } }
          end
          local body = message.effect
          if body then return state, { { kind = 'publish', body = body } } end
        else
          outputs[#outputs + 1] = { body = message }
          if message.kind == 'saved_conversation' or message.kind == messages.session_rejected then state = true end
        end
        return state, {}
      end,
    },
    channel = 'channel', tool_gate = 'custom-gate', provider_peers = { ['mock-plugin'] = true },
    resuming = resuming, validate_import = validate,
    sessions = {
      producer_id = function() return 'recorder' end,
      current_id = function() if current_id ~= false then return 'current' end end,
      check_import = function(id, validator)
        assert(validator == validate)
        preflights[#preflights + 1] = id
        if id == 'bad' then return 'invalid import' end
      end,
    },
    shutdown = function(code) shutdowns[#shutdowns + 1] = { code = code } end,
  }
  frontend.start()
  return frontend.prepare_import, frontend.waiting_for, frontend.fail
end
local function row(body, from, flags)
  local entry = flags or {}
  entry.origin = entry.origin or 'step'
  entry.payload = encode({ type = entry.message_type or 'event', from = from, ts = 'stamp', body = body })
  return entry
end
do
  local startup = require('frontend.instruction_startup')
  local peer = 'git-worktree'
  local hello = { kind = peer .. '.hello' }
  local on_entry = nefor.bus.on_entry
  local receive
  local through = 0
  local position = 0
  nefor.bus.on_entry = function(handler, start)
    assert(start == 1)
    receive = handler
    return through
  end
  local function deliver_hello(from, flags)
    position = position + 1
    receive(row(hello, from, flags), position)
  end

  local prepared, opened, resolve_reply = 0, 0, nil
  local resolve = function() end
  local readiness = startup.new {
    peer = peer,
    resolve = resolve,
    prepare = function(resolver, reply)
      assert(resolver == resolve)
      prepared = prepared + 1
      resolve_reply = reply
    end,
    failed = error,
  }
  readiness.listen()
  readiness.then_activate(function() opened = opened + 1 end, function() error('unexpected startup discard') end)

  deliver_hello(peer, { origin = peer })
  deliver_hello(peer, { target = 'private' })
  deliver_hello('other-peer', nil)
  assert(prepared == 0 and opened == 0, 'only a current-launch peer broadcast can resolve instruction scope')

  deliver_hello(peer, nil)
  assert(prepared == 1, 'a current-launch hello must start instruction preparation')
  assert(opened == 0, 'activation must wait for the Git root reply')
  deliver_hello(peer, nil)
  assert(prepared == 1 and opened == 0, 'a duplicate hello must not restart pending preparation')
  resolve_reply(true)
  deliver_hello(peer, nil)
  assert(prepared == 1 and opened == 1, 'successful preparation must activate exactly once')

  through = 2
  position = 0
  local early = startup.new {
    peer = peer,
    prepare = function(_, reply)
      assert(position == through, 'wait for the entire current-launch prefix')
      reply(true)
    end,
    failed = error,
  }
  early.listen()
  nefor.bus.on_entry = on_entry
  deliver_hello(peer, nil)
  deliver_hello('other-peer', nil)
  early.then_activate(function() opened = opened + 1 end)
  assert(opened == 2, 'an early reply must open the staged session exactly once')

  through, position = 1, 0
  local said
  local without_root = startup.new {
    peer = peer, prepare = function(_, reply) reply(false, { message = 'no root' }) end,
    failed = function(message) said = message end,
  }
  nefor.bus.on_entry = function(handler) receive = handler; return through end
  without_root.listen()
  nefor.bus.on_entry = on_entry
  local given_up = false
  without_root.then_activate(function() error('opened without a root') end, function() given_up = true end)
  deliver_hello(peer, nil)
  assert(given_up and said:find('no root', 1, true), 'a failure gives the session up and says why')
end
local function event(body, from, flags) fold(row(body, from, flags)) end
local function input(frame)
  if frame.next_session then frame = { input = { kind = 'fixture.switch', request = frame.next_session } } end
  on_stdout(encode(frame))
end
local function local_effect(body) input { input = { kind = 'fixture.effect', effect = body } } end
local prepare = install(true)
assert(#views == 1 and views[1].content == 'false')
prepare({row(chat.error_appended { message = 'old raw event' }, 'agentic-loop'), row(chat.interrupt_all {}, 'nefor-tui')},
  'current')
event(chat.error_appended { message = 'deferred' }, 'agentic-loop')
event(chat.error_appended { message = 'wrong origin' }, 'agentic-loop', { origin = 'engine' })
event(chat.error_appended { message = 'wrong target' }, 'agentic-loop', { target = 'another-peer' })
event(chat.error_appended { message = 'wrong source' }, 'mag')
event({ kind = 'mag.host.rejected' }, 'mag')
local_effect(chat.submitted { text = 'not admitted before opening' })
assert(#outputs == 0 and #bus == 0)
assert(#outputs == 0)
assert(#views == 1 and views[1].content == 'false')
event(sessions.session_start { session_id = 'current', producer_id = 'recorder' }, 'sessions')
assert(#outputs == 2 and outputs[1].body.kind == 'saved_conversation' and outputs[2].body.message == 'deferred')
assert(#views == 2 and views[2].content == 'true')
assert(#bus == 0)

event(graph.run_started {}, 'mag')
event(chat.auth_status {}, 'mock-plugin')
event(approval.permission_requested {}, 'tool-validator', { target = 'nefor-tui' })
assert(#outputs == 5 and outputs[3].body.kind == graph.run_started.kind and outputs[4].body.kind == chat.auth_status.kind
  and outputs[5].body.kind == approval.permission_requested.kind)
-- Retired raw requests must still be rejected if a peer sends old wire text.
input { input = { kind = 'sessions.new_request' } }
input { input = { kind = 'sessions.resume_request', session_id = 'next' } }
input { input = conversation.fact_recorded {} }
input { input = { kind = 'chat.unrecognized' } }
assert(#bus == 0)
input { next_session = { resume = 'bad', request_id = 'bad-request' } }
assert(#outputs == 6 and outputs[6].body.kind == messages.switch_refused
  and outputs[6].body.message == 'invalid import' and #bus == 0 and #shutdowns == 0)
local_effect(chat.submitted { text = 'still active' })
assert(bus[1].envelope.from == 'nefor-tui' and bus[1].target == nil)
input { next_session = { resume = 'next', request_id = 'next-request' } }
assert(#preflights == 2 and #outputs == 7 and outputs[7].next_session.request_id == 'next-request' and #bus == 1)
local_effect(sessions.model_selected { model = "too late" })
assert(#bus == 1, "ordinary input admitted before connector ACK")
input { accepted = true }
assert(bus[2].target == 'sessions' and bus[2].envelope.from == 'example-agent')
local request = bus[2].envelope.body
assert(request.kind == sessions.flush_requested.kind and request.allow_empty_handoff == true
  and request.session_id == 'current' and request.producer_id == 'recorder' and request.request_id)
on_flush(row(sessions.flush_done { producer_id = 'recorder', session_id = 'current', request_id = 'of another actor' },
  'sessions'))
local function flushed(failure)
  on_flush(row(sessions.flush_done { producer_id = 'recorder', session_id = 'current', error = failure,
    request_id = bus[#bus].envelope.body.request_id }, 'sessions'))
end
event(chat.error_appended { message = 'retired' }, 'agentic-loop')
local_effect(chat.submitted { text = 'retired' })
assert(#shutdowns == 0 and #outputs == 7 and #bus == 2)
flushed()
assert(#shutdowns == 1 and shutdowns[1].code == 0)

-- If the rest of the session can't be written, the engine ends and says why:
-- the terminal already waits for the next one, and would wait forever.
for _, leave in ipairs {
  function()
    input { next_session = { request_id = 'next-request' } }
    input { accepted = true }
  end,
  function() input { frontend_quit = true } end,
} do
  install()
  event(sessions.session_start { session_id = 'current', producer_id = 'recorder' }, 'sessions')
  leave()
  flushed { code = 'persistence_failed', message = 'disk full' }
  assert(#shutdowns == 1 and shutdowns[1].code == 1)
  assert(errors[#errors]:find('disk full', 1, true), 'the reason is logged')
end

-- A session that hasn't opened yet shows nothing, except what it waits for when that
-- takes long.
do
  local _, waiting_for = install()
  assert(#views == 0)
  waiting_for { 'git-worktree', 'mag' }
  assert(#views == 1 and outputs[1].body.kind == messages.waiting_for and outputs[1].body.names[2] == 'mag')
end

-- Why nefor can't go on is left for the terminal to say once the screen is gone.
do
  local _, _, fail = install()
  fail('mag stopped')
  assert(last_words == 'mag stopped' and #shutdowns == 1 and shutdowns[1].code == 1)
  input { frontend_quit = true }
  assert(#shutdowns == 1, 'the closed terminal changes nothing')
end

-- Once the session is open, what the recorder says while opening one changes
-- nothing, and the screen goes on.
do
  install()
  event(sessions.session_start { session_id = 'current', producer_id = 'recorder' }, 'sessions')
  local shown = #outputs
  event(sessions.session_start { session_id = 'other', producer_id = 'other' }, 'sessions')
  event(sessions.session_start { session_id = 'other', producer_id = 'other' }, 'an-actor')
  event(sessions.transition_failed { operation = 'resume', message = 'no' }, 'sessions')
  event(sessions.session_end { session_id = 'current', producer_id = 'recorder' }, 'sessions')
  assert(#outputs == shown and #shutdowns == 0)
  event(chat.error_appended { title = 'later', message = 'still shown' }, 'agentic-loop')
  assert(#outputs == shown + 1)
end

-- What a provider reported before the session opened is shown, and the screen
-- asks for account usage once, after the resume has ended.
do
  local usage = require('nefor.account_usage_protocol')
  on_open = usage.query { usage_ids = { 'mock-plugin/plan' } }
  local prepare_empty = install(true)
  prepare_empty({}, 'current')
  local reported = usage.values { values = { { usage_id = 'mock-plugin/plan', usage = { kind = 'free' } } } }
  event(reported, 'mock-plugin')
  event(reported, 'unconfigured-provider')
  assert(#outputs == 0 and #bus == 0, 'nothing is asked while the session is resuming')
  event(sessions.session_start { session_id = 'current', producer_id = 'recorder' }, 'sessions')
  local shown = #outputs
  assert(outputs[shown].body.kind == usage.values.kind)
  assert(#bus == 1 and bus[1].target == nil and bus[1].envelope.from == 'nefor-tui'
    and bus[1].envelope.body.kind == usage.query.kind)
  event(reported, 'mock-plugin')
  assert(#outputs == shown + 1 and #bus == 1, 'later values are shown without another question')
  on_open = nil
end

install()
event(sessions.session_start { session_id = 'current', producer_id = 'recorder' }, 'sessions')
local_effect(chat.interrupt_all {})
input { frontend_quit = true }
local_effect(chat.submitted { text = 'after quit' })
assert(#outputs == 1 and #bus == 2 and #shutdowns == 0)
assert(bus[1].envelope.from == 'nefor-tui' and bus[1].envelope.body.kind == chat.interrupt_all.kind)
assert(bus[2].target == 'sessions' and bus[2].envelope.from == 'example-agent')
request = bus[2].envelope.body
assert(request.kind == sessions.flush_requested.kind and request.allow_empty_handoff == true
  and request.session_id == 'current' and request.producer_id == 'recorder' and request.request_id)
flushed()
assert(#shutdowns == 1 and shutdowns[1].code == 0)

install()
event(sessions.session_start { session_id = 'current', producer_id = 'recorder' }, 'sessions')
local function scoped_route(body, sources, impostor)
  local count = #outputs
  event(body, impostor)
  event(body, sources[1], { target = 'another-peer' })
  assert(#outputs == count, 'unexpected route for ' .. body.kind)
  for i, source in ipairs(sources) do
    event(body, source, i == 1 and { target = 'nefor-tui' } or nil)
    assert(#outputs == count + i and outputs[count + i].body.kind == body.kind, 'missing ' .. source .. ' route for ' .. body.kind)
  end
end
scoped_route(approval.permission_closed { id = 'closed' }, { 'custom-gate', 'mag' }, 'tool-gate')
scoped_route(sessions.reasoning_selection_ack { effort = 'low' }, { 'agentic-loop', 'mock-plugin' }, 'unconfigured-provider')

local real_stderr = io.stderr
local stderr = {}
io.stderr = { write = function(_, line) stderr[#stderr + 1] = line end, flush = function() end }
local function refused(operation, message)
  event(sessions.transition_failed { operation = operation, producer_id = 'recorder', message = message,
    session_id = operation == 'resume' and 'current' or nil, request_id = 'switch' }, 'sessions')
end

-- Quitting while a saved session is still read leaves nothing to write.
install(true)
assert(#views == 1, 'a private resume must send a view before any lifecycle row')
input { frontend_quit = true }
assert(#bus == 0 and #shutdowns == 1 and shutdowns[1].code == 0, 'uncommitted resume must close without a flush')

-- A session the recorder refuses says why, and then another one can be opened.
local retry = { resume = 'saved', request_id = 'retry' }
for _, operation in ipairs { 'resume', 'new' } do
  install(operation == 'resume', false)
  input { next_session = retry }
  assert(#outputs == 0 and #preflights == 0 and #shutdowns == 0, 'nothing to leave before the recorder answers')
  refused(operation, 'cannot acquire the session')
  assert(#outputs == 1 and outputs[1].body.kind == messages.session_rejected
    and outputs[1].body.message == 'cannot acquire the session')
  local_effect(chat.submitted { text = 'blocked after failure' })
  local_effect(chat.surface_ready {})
  assert(#outputs == 1 and #bus == 0 and #shutdowns == 0 and #stderr == 0)
  input { next_session = { resume = 'bad', request_id = 'bad-retry' } }
  assert(outputs[2].body.kind == messages.switch_refused and #preflights == 1 and #shutdowns == 0)
  input { next_session = retry }
  input { next_session = retry }
  assert(#outputs == 3 and #preflights == 2 and #shutdowns == 0 and outputs[3].next_session.request_id == 'retry')
  input { accepted = true }
  connector_exit('peer closed')
  assert(#shutdowns == 1 and shutdowns[1].code == 0 and #bus == 0, 'unopened recovery must not request flush')
end
install(true, false)
refused('resume', 'cannot acquire the session')
input { frontend_quit = true }
assert(#shutdowns == 1 and shutdowns[1].code == 0)

-- Without a terminal to say it on, the engine ends.
install(true, false)
write_error = true
refused('resume', 'cannot acquire the session')
assert(#outputs == 1 and #shutdowns == 1 and shutdowns[1].code == 1)
io.stderr = real_stderr

-- What agents do while they work reaches the inspector: the messages as their
-- senders write them, through the frontend and into the chat's own state.
local preview = require('frontend.chat.inspector_state')
local runs = require('frontend.chat.runs')
local provider = require('nefor.provider_protocol')
local tool = require('nefor.tool_protocol')
local gate_invoke = tool.addressed('custom-gate', tool.invoke)
-- The node that asks the model runs in this config, not in the graph host.
local model_node = require('nodes.model_turn').name
local state = { runs = {} }
local reducers = {
  [graph.run_started.kind] = runs.run_started, [graph.actor_spawned.kind] = runs.actor_spawned,
  [graph.actor_killed.kind] = runs.actor_killed,
  [provider.generate.kind] = preview.call_started, [gate_invoke.kind] = preview.call_started,
  [provider.compact.kind] = preview.compaction_started, [provider.event.kind] = preview.provider_event,
  [tool.stream.kind] = preview.tool_event, [tool.result.kind] = preview.tool_event,
}
local function shows(body, source)
  local n = #outputs
  event(body, source)
  assert(#outputs == n + 1 and outputs[n + 1].body.kind == body.kind, body.kind)
  state = reducers[body.kind](state, outputs[n + 1].body, 2)
end
local function drops(body, source, flags)
  local n = #outputs
  event(body, source, flags)
  assert(#outputs == n, body.kind)
end
local function invocation(id, run, actor, slot)
  return { capability_id = id, run_id = run, actor_id = actor, run_scope = 'r1', session_id = 'current',
    conversation_id = 'c', principal = 'subagent', tool_slot = slot }
end
local function ask_model(id, run)
  return provider.generate { request_id = id, provider = 'mock-plugin', conversation_id = 'c',
    invocation = invocation(id, run, 'model') }
end
local function answer(id, kind, fields)
  local body = provider.event { request_id = id, provider = 'mock-plugin', conversation_id = 'c', event = kind }
  for key, value in pairs(fields or {}) do body[key] = value end
  return body
end

install(false)
event(sessions.session_start { session_id = 'current', producer_id = 'recorder' }, 'sessions')
for _, run in ipairs { 'run', 'other' } do
  shows(graph.run_started { run_id = run, scope = 'r1', session_id = 'current', principal = 'subagent' }, 'mag')
  shows(graph.actor_spawned { run_id = run, id = 'model', factory = 'llm' }, 'mag')
end
shows(graph.actor_spawned { run_id = 'run', id = 'tools', factory = 'run-tool' }, 'mag')

shows(ask_model('r1/1', 'run'), model_node)
shows(ask_model('r2/1', 'other'), model_node)
shows(answer('r1/1', 'reasoning_delta', { text = 'thinking' }), 'mock-plugin')
shows(answer('r2/1', 'text_delta', { text = 'elsewhere' }), 'mock-plugin')
shows(answer('r1/1', 'text_delta', { text = 'answer' }), 'mock-plugin')
shows(answer('r1/1', 'tool_call', { id = 'r1/2', name = 'check', arguments = { path = 'fixture' } }), 'mock-plugin')
shows(provider.compact { request_id = 'r1/3', provider = 'mock-plugin', conversation_id = 'c',
  invocation = invocation('r1/3', 'run', 'model') }, model_node)
shows(answer('r1/3', 'compacted', { checkpoint = {} }), 'mock-plugin')
drops(answer('r1/1', 'usage', { completion_tokens = 3 }), 'mock-plugin')
drops(answer('r1/1', 'completed', { result = {} }), 'mock-plugin')

-- A config can call tools and models itself, outside any workflow.
for i, own in ipairs { false, {}, { run_id = 'run' } } do
  drops(gate_invoke { id = 'own/' .. i, name = 'check', args = {}, invocation = own or nil }, 'own-actor')
  drops(provider.generate { request_id = 'own/m' .. i, invocation = own or nil }, 'own-actor')
end
shows(gate_invoke { id = 'r1/2', from = 'tools', name = 'check', args = { path = 'fixture' },
  invocation = invocation('r1/2', 'run', 'tools', { firing_id = 'firing:1', index = 1 }) }, 'mag')
-- The gate asks the tool's source under an id of its own, and the source answers that.
drops(tool.addressed('source', tool.invoke) { id = 'gate/7', caller_id = 'r1/2', name = 'check' }, 'custom-gate')
drops(tool.stream { id = 'gate/7', stream = 'stdout', text = 'live' }, 'source')
shows(tool.stream { id = 'r1/2', stream = 'stdout', text = 'live' }, 'custom-gate')
drops(tool.result { id = 'gate/7', output = 'done' }, 'source')
shows(tool.result { id = 'r1/2', name = 'check', output = 'done' }, 'custom-gate')

-- A stopped agent's output can still be on its way, and so can its next request.
shows(graph.actor_killed { run_id = 'other', id = 'model', reason = 'killed' }, 'mag')
drops(answer('r2/1', 'text_delta', { text = 'late' }), 'mock-plugin')
drops(ask_model('r2/2', 'other'), model_node)

local function values(run, actor, stream)
  local seen = {}
  for i, item in ipairs(state.runs[run].nodes[actor].streams[stream]) do
    local value = item.value
    seen[i] = value.kind .. ' ' .. (value.text or value.value.output or value.value.name)
  end
  return table.concat(seen, ', ')
end
assert(values('run', 'model', 'provider') == 'reasoning thinking, assistant answer, tool_call check, '
  .. 'compaction Compacting the conversation…, compaction The conversation was compacted.')
assert(values('run', 'tools', 'capability') == 'tool_call check, stdout live, tool_result done')
assert(values('other', 'model', 'provider') == 'assistant elsewhere')
for _, item in ipairs(state.runs.run.nodes.tools.streams.capability) do
  assert(item.capability_id == 'r1/2' and item.batch_id == 'firing:1')
end
print('example_agent: opening, leaving and live agent output passed')
