local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path

local payloads, outputs, bus, shutdowns, errors = {}, {}, {}, {}, {}
local fold, on_flush, on_stdout, on_timeout, connector_exit, write_error
local views
local function encode(value)
  payloads[#payloads + 1] = value
  return tostring(#payloads)
end
local function decode(payload) return assert(payloads[tonumber(payload)], payload) end
nefor = {
  json = { encode = encode, decode = decode },
  log = { error = function(message) errors[#errors + 1] = message end },
  engine = { check_frame = function() return true end, now = function() return 'now' end, send = function(payload, target)
    bus[#bus + 1] = { envelope = decode(payload), target = target }
  end },
  bus = {
    on_fold = function(f) fold = f end,
    on_event = function(kind, f) if kind == 'sessions.flush_done' then on_flush = f end end,
  },
  process = { after = function(ms, callback)
    assert(ms == 2000); on_timeout = callback; return function() end
  end, connect_unix_lines = function(channel, receive, closed)
    assert(channel == 'channel')
    on_stdout, connector_exit = receive, closed
    return function(line)
      if write_error then return nil, 'broken pipe' end
      local frame = decode(line:sub(1, -2))
      if frame.next_session then
        outputs[#outputs + 1] = frame
      else
        assert(frame.kind == 'view')
        views[#views + 1] = frame.root
      end
      return true
    end
  end },
}
local example = require('frontend.example_agent')
local sessions = require('nefor.session_protocol')
local chat = require('nefor.chat_protocol')
local outcomes = require('frontend.chat.switch_contract')
local graph = require('nefor.graph_protocol')
local conversation = require('nefor.conversation_protocol')
local approval = require('nefor.approval_protocol')
local preflights = {}
local validate = function() end
local on_open
local function install(expected, replacement, current_id)
  on_timeout, write_error = nil, nil
  outputs, bus, shutdowns, errors, preflights, views = {}, {}, {}, {}, {}, {}
  local frontend = example.new {
    model = {
      initial_state = false,
      on_open = on_open,
      view = function(state) return { kind = 'text', content = tostring(state) } end,
      update = function(state, message, is_input)
        if is_input then
          if message.kind == 'fixture.switch' then
            return state, { { kind = 'emit', body = { next_session = message.request } } }
          end
          local body = message.effect
          if body then return state, { { kind = 'send_to', body = body } } end
        else
          local body = {}
          for key, value in pairs(message) do if key ~= '_event_source' then body[key] = value end end
          outputs[#outputs + 1] = { from = message._event_source, body = body }
          if body.kind == sessions.resume_ended.kind or body.kind == outcomes.startup_rejected then state = true end
        end
        return state, {}
      end,
    },
    channel = 'channel', tool_gate = 'custom-gate', provider_peers = { ['mock-plugin'] = true },
    expected_opening = expected, replacement = replacement, validate_import = validate,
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
  return frontend.prepare_import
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
  local on_event = nefor.bus.on_event
  local pattern, receive
  nefor.bus.on_event = function(kind, handler) pattern, receive = kind, handler end
  local function deliver_hello(from, flags, before_attachment)
    if pattern == '*' or pattern == hello.kind then
      receive(row(hello, from, flags), before_attachment)
    end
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
  nefor.bus.on_event = on_event
  readiness.then_activate(function() opened = opened + 1 end, function() error('unexpected startup discard') end)

  deliver_hello(peer, { historical = true }, true)
  deliver_hello(peer, { historical = true }, false)
  deliver_hello(peer, { origin = peer }, true)
  deliver_hello(peer, { target = 'private' }, true)
  deliver_hello('other-peer', nil, true)
  assert(prepared == 0 and opened == 0, 'only a current-launch peer broadcast can resolve instruction scope')

  deliver_hello(peer, nil, true)
  assert(prepared == 1, 'a current-launch hello already on the bus must start instruction preparation')
  assert(opened == 0, 'activation must wait for the Git root reply')
  deliver_hello(peer, nil, false)
  assert(prepared == 1 and opened == 0, 'a duplicate hello must not restart pending preparation')
  resolve_reply(true)
  deliver_hello(peer, nil, false)
  assert(prepared == 1 and opened == 1, 'successful preparation must activate exactly once')

  nefor.bus.on_event = function(kind, handler)
    assert(kind == hello.kind)
    handler(row(hello, peer), true)
  end
  local early = startup.new {
    peer = peer,
    prepare = function(_, reply) reply(true) end,
    failed = error,
  }
  early.listen()
  nefor.bus.on_event = on_event
  assert(not early.timeout(), 'synchronous preparation already completed')
  local function activate() opened = opened + 1 end
  early.then_activate(activate)
  early.then_activate(activate)
  assert(opened == 2, 'an early reply must open the staged session exactly once')
end
local function event(body, from, flags) fold(row(body, from, flags)) end
local function input(frame)
  if frame.next_session then frame = { input = { kind = 'fixture.switch', request = frame.next_session } } end
  on_stdout(encode(frame))
end
local function local_effect(body) input { input = { kind = 'fixture.effect', effect = body } } end
local expected = { session_id = 'current', producer_id = 'recorder', request_id = 'switch', resume_id = 'resume' }
local function resume_start()
  local body = sessions.session_start(expected)
  body.from_resume = true
  event(body, 'sessions')
end

local prepare = install(expected)
assert(#views == 1 and views[1].content == 'false')
prepare({row(chat.error_appended { message = 'old raw event' }, 'engine'), row(chat.interrupt_all {}, 'nefor-tui')},
  { type = 'event', from = 'sessions', ts = 'stamp', body = sessions.session_start {
    session_id = 'current', producer_id = 'recorder', request_id = 'switch', resume_id = 'resume', from_resume = true } },
  { type = 'event', from = 'sessions', ts = 'stamp', body = sessions.resume_ended {
    session_id = 'current', producer_id = 'recorder', request_id = 'switch', resume_id = 'resume', replayed = 2 } })
event(chat.error_appended { message = 'old raw event' }, 'engine', { historical = true })
event(chat.interrupt_all {}, 'nefor-tui', { historical = true })
event(chat.error_appended { message = 'deferred' }, 'engine')
event(chat.error_appended { message = 'wrong origin' }, 'engine', { origin = 'engine' })
event(chat.error_appended { message = 'wrong target' }, 'engine', { target = 'another-peer' })
event(chat.error_appended { message = 'wrong source' }, 'mag')
event({ kind = 'mag.host.rejected' }, 'mag')
local_effect(chat.submitted { text = 'not admitted before opening' })
assert(#outputs == 0 and #bus == 0)
local wrong_start = sessions.session_start(expected)
wrong_start.from_resume, wrong_start.session_id = true, 'wrong'
event(wrong_start, 'sessions')
local done = sessions.resume_ended(expected)
done.replayed = 2
event(done, 'sessions')
assert(#outputs == 0)
resume_start()
local wrong_done = sessions.resume_ended(done)
wrong_done.request_id = 'other-request'
event(wrong_done, 'sessions')
event(done, 'sessions', { target = 'nefor-tui' })
event(done, 'impostor')
assert(#outputs == 0)
assert(#views == 1 and views[1].content == 'false')
event(conversation.projection_delta { session_id = 'other-session' }, 'conversation-manager')
event(done, 'sessions')
assert(#outputs == 3 and outputs[1].body.kind == sessions.session_start.kind
  and outputs[2].body.kind == sessions.resume_ended.kind and outputs[3].body.message == 'deferred')
assert(#views == 2 and views[2].content == 'true')
assert(#bus == 0)

event(graph.run_started {}, 'mag')
event(chat.auth_status {}, 'mock-plugin')
event(approval.permission_requested {}, 'engine', { target = 'nefor-tui' })
assert(#outputs == 6 and outputs[4].from == 'mag' and outputs[5].from == 'mock-plugin' and outputs[6].from == 'engine' and outputs[6].body.kind == approval.permission_requested.kind)
-- Retired raw requests must still be rejected if a peer sends old wire text.
input { input = { kind = 'sessions.new_request' } }
input { input = { kind = 'sessions.resume_request', session_id = 'next' } }
input { input = conversation.fact_recorded {} }
input { input = { kind = 'chat.unrecognized' } }
assert(#bus == 0)
input { next_session = { resume = 'bad', request_id = 'bad-request' } }
assert(#outputs == 7 and outputs[7].from == 'frontend' and outputs[7].body.kind == outcomes.preflight_rejected and outputs[7].body.request_id == 'bad-request'
  and outputs[7].body.session_id == 'bad' and outputs[7].body.operation == 'resume' and #bus == 0 and #shutdowns == 0)
local_effect(chat.submitted { text = 'still active' })
assert(bus[1].envelope.from == 'nefor-tui' and bus[1].target == nil)
input { next_session = { resume = 'next', request_id = 'next-request' } }
assert(#preflights == 2 and #outputs == 8 and outputs[8].next_session.request_id == 'next-request' and #bus == 1)
local_effect(sessions.model_selected { model = "too late" })
assert(#bus == 1, "ordinary input admitted before connector ACK")
input { accepted = true }
assert(bus[2].target == 'sessions' and bus[2].envelope.from == 'example-agent')
local request = bus[2].envelope.body
assert(request.kind == sessions.flush_requested.kind and request.allow_empty_handoff == true
  and request.session_id == 'current' and request.producer_id == 'recorder' and request.request_id)
local function flushed(index, producer, id, request_override, flags, from, failure)
  on_flush(row(sessions.flush_done { producer_id = producer, session_id = id, error = failure,
    request_id = request_override or bus[index].envelope.body.request_id }, from or 'sessions', flags))
end
flushed(2, 'other-producer', 'current')
flushed(2, 'recorder', 'other-session')
flushed(2, 'recorder', 'current', 'other-request')
flushed(2, 'recorder', 'current', nil, { historical = true })
flushed(2, 'recorder', 'current', nil, { target = 'nefor-tui' })
flushed(2, 'recorder', 'current', nil, nil, 'impostor')
event(chat.error_appended { message = 'retired' }, 'engine')
local_effect(chat.submitted { text = 'retired' })
assert(#shutdowns == 0 and #outputs == 8 and #bus == 2)
flushed(2, 'recorder', 'current')
flushed(2, 'recorder', 'current')
assert(#shutdowns == 1 and shutdowns[1].code == 0)

-- What a provider reported before the session opened is shown, and the screen
-- asks for account usage once, after the resume has ended.
do
  local usage = require('nefor.account_usage_protocol')
  on_open = usage.query { usage_ids = { 'mock-plugin/plan' } }
  local prepare_empty = install(expected)
  local started = sessions.session_start(expected)
  started.from_resume = true
  local ended = sessions.resume_ended(expected)
  ended.replayed = 0
  prepare_empty({}, { type = 'event', from = 'sessions', body = started },
    { type = 'event', from = 'sessions', body = ended })
  local reported = usage.values { values = { { usage_id = 'mock-plugin/plan', usage = { kind = 'free' } } } }
  event(reported, 'mock-plugin')
  event(reported, 'unconfigured-provider')
  resume_start()
  assert(#outputs == 0 and #bus == 0, 'nothing is asked while the session is resuming')
  event(ended, 'sessions')
  local shown = #outputs
  assert(outputs[shown].from == 'mock-plugin' and outputs[shown].body.kind == usage.values.kind)
  assert(#bus == 1 and bus[1].target == nil and bus[1].envelope.from == 'nefor-tui'
    and bus[1].envelope.body.kind == usage.query.kind)
  event(reported, 'mock-plugin')
  assert(#outputs == shown + 1 and #bus == 1, 'later values are shown without another question')
  on_open = nil
end

install(expected)
resume_start()
event(done, 'sessions') -- advertised count is two, but no saved rows were read
assert(#outputs == 0 and #bus == 0 and #shutdowns == 1 and shutdowns[1].code == 1)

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
flushed(2, 'recorder', 'current')
assert(#shutdowns == 1 and shutdowns[1].code == 0)

install()
event(sessions.session_start { session_id = 'current', producer_id = 'recorder' }, 'sessions')
local function scoped_route(body, sources, impostor)
  local count = #outputs
  event(body, impostor)
  event(body, sources[1], { target = 'another-peer' })
  event(body, sources[1], { historical = true })
  assert(#outputs == count, 'unexpected route for ' .. body.kind)
  for i, source in ipairs(sources) do
    event(body, source, i == 1 and { target = 'nefor-tui' } or nil)
    assert(#outputs == count + i and outputs[count + i].from == source, 'missing ' .. source .. ' route for ' .. body.kind)
  end
end
scoped_route(approval.permission_closed { id = 'closed' }, { 'custom-gate', 'mag' }, 'tool-gate')
scoped_route(sessions.reasoning_selection_ack { effort = 'low' }, { 'engine', 'mock-plugin' }, 'unconfigured-provider')

local real_stderr = io.stderr
local stderr = {}
io.stderr = { write = function(_, line) stderr[#stderr + 1] = line end, flush = function() end }
local function activation_failure(fields, from, flags)
  local body = sessions.transition_failed(expected)
  body.operation, body.before_activation, body.message = 'resume', true, 'cannot acquire saved session'
  for field, value in pairs(fields or {}) do body[field] = value end
  event(body, from or 'sessions', flags)
end

-- An initial resume can have the same kind of request ID as a replacement.
for _, replacement in ipairs { false, true } do
  install(expected, replacement)
  assert(#views == 1, 'a private resume must send a view before any lifecycle row')
  input { frontend_quit = true }
  assert(#bus == 0 and #shutdowns == 1 and shutdowns[1].code == 0, 'uncommitted resume must close without a flush')
end

-- Only an original correlated recorder rejection plus private pipe input permits recovery.
install(expected, false, false)
local recovery = { resume = 'saved', request_id = 'retry', recover = expected }
input { next_session = recovery }
activation_failure({request_id = 'different'})
activation_failure({producer_id = 'different'})
activation_failure({resume_id = 'different'})
activation_failure({session_id = 'different'})
activation_failure({}, 'impostor')
activation_failure({}, nil, { historical = true })
activation_failure({}, nil, { target = 'nefor-tui' })
activation_failure({}, nil, { origin = 'plugin' })
input { next_session = recovery }
assert(#outputs == 0 and #preflights == 0 and #shutdowns == 0)
activation_failure()
activation_failure()
assert(#outputs == 1 and outputs[1].body.kind == outcomes.startup_rejected and not on_timeout)
local_effect(chat.submitted { text = 'blocked after failure' })
event(recovery, 'nefor-tui')
input { next_session = { resume = 'saved', request_id = 'retry' } }
input { next_session = { resume = 'saved', request_id = expected.request_id, recover = expected } }
input { next_session = { resume = 'saved', request_id = 'retry', recover = { request_id = expected.request_id } } }
assert(#outputs == 1 and #bus == 0 and #preflights == 0 and #shutdowns == 0)
input { next_session = { resume = 'bad', request_id = 'bad-retry', recover = expected } }
assert(outputs[2].body.kind == outcomes.preflight_rejected and #preflights == 1 and #shutdowns == 0)
input { next_session = recovery }
input { next_session = recovery }
assert(#outputs == 3 and #preflights == 2 and #shutdowns == 0 and #bus == 0)
assert(outputs[3].next_session.permission_mode == nil and outputs[3].next_session.request_id == 'retry'
  and outputs[3].next_session.recover == nil)
input { accepted = true }
input { accepted = true }
assert(#shutdowns == 1 and shutdowns[1].code == 0 and #bus == 0, 'unopened recovery must not request flush')

install(expected, true, false)
for _, wrong in ipairs {
  {producer_id = 'old'}, {session_id = 'wrong'}, {request_id = 'stale'}, {resume_id = 'stale'},
  {operation = 'new'}, {before_activation = false}, {message = ''}, {_restore = {}},
  {kind = outcomes.replacement_failed},
} do
  activation_failure(wrong)
end
activation_failure({}, 'impostor')
for _, flags in ipairs { {historical = true}, {origin = 'plugin'}, {target = 'nefor-tui'}, {message_type = 'system'} } do
  activation_failure({}, nil, flags)
end
assert(#outputs == 0 and #shutdowns == 0 and not on_timeout)
activation_failure()
activation_failure()
local_effect(chat.submitted { text = 'blocked after failure' })
local_effect(chat.surface_ready {})
input { next_session = { resume = 'newer', request_id = 'r' } }
assert(#outputs == 1 and #bus == 0 and #shutdowns == 0 and #stderr == 0 and not on_timeout)
assert(outputs[1].from == 'frontend' and outputs[1].body.kind == outcomes.startup_rejected
  and outputs[1].body.operation == 'resume' and outputs[1].body.attempt.request_id == 'switch'
  and outputs[1].body.attempt.session_id == 'current' and outputs[1].body.attempt.resume_id == 'resume')
input { next_session = recovery }
assert(outputs[2].next_session.request_id == 'retry')
input { accepted = true }
connector_exit('peer closed')
assert(#bus == 0 and #shutdowns == 1 and shutdowns[1].code == 0 and #stderr == 0)

-- A late acquisition failure cannot replace a correlated live opening failure.
install(expected, true)
resume_start()
activation_failure()
event(sessions.transition_failed { operation = 'resume', producer_id = 'recorder', session_id = 'current',
  request_id = 'switch', resume_id = 'wrong', message = 'wrong replay' }, 'sessions')
assert(#outputs == 0 and #shutdowns == 0)
local abort = sessions.transition_failed(expected)
abort.operation, abort.message = 'resume', 'Session reconstruction is incomplete'
-- A saved or targeted lookalike is not the original broadcast abort, even
-- with matching IDs.
event(abort, 'sessions', { historical = true })
event(abort, 'sessions', { target = 'nefor-tui' })
assert(#outputs == 0 and #shutdowns == 0 and not on_timeout,
  'non-original content was admitted as an abort')
-- The genuine abort retires the opening.
event(abort, 'sessions')
assert(#outputs == 1 and outputs[1].body.kind == outcomes.replacement_failed and #shutdowns == 0)
event(abort, 'sessions')
assert(#outputs == 1 and #shutdowns == 0, 'a duplicate abort must be inert')
on_timeout()
assert(#shutdowns == 1 and shutdowns[1].code == 1 and #stderr == 1)

-- Fresh acquisition can emit the recorder's optional `new` shape, without a destination or resume ID.
install({ request_id = 'fresh' }, true, false)
local fresh = sessions.transition_failed { operation = 'new', producer_id = 'recorder', request_id = 'fresh', message = 'creation failed' }
event(sessions.transition_failed { operation = 'new', producer_id = 'recorder', request_id = 'fresh', session_id = 'invented', message = 'no' }, 'sessions')
assert(#outputs == 0)
event(fresh, 'sessions')
assert(#outputs == 1 and outputs[1].body.kind == outcomes.startup_rejected
  and outputs[1].body.operation == 'new' and outputs[1].body.attempt.session_id == nil)
input { next_session = { request_id = 'new-retry', recover = outputs[1].body.attempt } }
assert(outputs[2].next_session.request_id == 'new-retry')
input { accepted = true }
assert(#shutdowns == 1 and shutdowns[1].code == 0 and #bus == 0)

-- An accepted opening is immune to a delayed/duplicate transition failure.
install({ request_id = 'fresh' }, true)
event(sessions.session_start { session_id = 'current', producer_id = 'recorder', request_id = 'fresh' }, 'sessions')
event(fresh, 'sessions')
local_effect(chat.submitted { text = 'opened' })
assert(#outputs == 1 and #shutdowns == 0 and #bus == 1)

-- A resume can fail before the recorder allocates a resume ID. Only exact absence matches.
local original_expected = expected
expected = { request_id = 'switch', session_id = 'current', producer_id = 'recorder' }
install(expected, true, false)
activation_failure({ resume_id = 'unexpected' })
assert(#outputs == 0)
activation_failure()
assert(#outputs == 1 and outputs[1].body.attempt.resume_id == nil)
input { frontend_quit = true }
assert(#shutdowns == 1 and shutdowns[1].code == 0)
expected = original_expected

-- Unavailable connector cannot keep the failed engine resident.
install(expected, true, false)
write_error = true
activation_failure()
assert(#outputs == 1 and #shutdowns == 1 and shutdowns[1].code == 1 and not on_timeout)
io.stderr = real_stderr

-- Feed natural producer envelopes through the installed fold and reduce the
-- private frames with the real TUI preview state (no fabricated correlation).
local preview = require('frontend.chat.preview_state')
local run_panel = require('frontend.chat.run_panel')
local provider = require('nefor.provider_protocol')
local tool = require('nefor.tool_protocol')
local gate_invoke = tool.addressed('custom-gate', tool.invoke)
local secret = 'never cross the private channel'
local function exact(t, keys)
  for key in pairs(t) do assert(keys[key], 'unexpected projected key: ' .. key) end
  for key in pairs(keys) do assert(t[key] ~= nil, 'missing projected key: ' .. key) end
end
local function emits(body, source, flags)
  local n = #outputs
  event(body, source, flags)
  assert(#outputs == n + 1, body.kind)
  assert(outputs[#outputs].from == source)
  return outputs[#outputs].body
end
local function drops(body, source, flags)
  local n = #outputs
  event(body, source, flags)
  assert(#outputs == n, body.kind)
end
local function inv(cap, actor, extras)
  local value = { capability_id = cap, actor_id = actor, run_id = 'run', run_scope = 'r1',
    session_id = 'current', conversation_id = 'c', provider = 'mock-plugin', principal = 'lead',
    root_conversation_id = secret, deferred_reply = true }
  for key, field in pairs(extras or {}) do value[key] = field end
  return value
end
local provider_id, tool_id = 'r1/cap-1', 'r1/cap-2'
local invoke_request = provider.invoke_requested { request_id = provider_id, provider = 'mock-plugin',
  conversation_id = 'c', invocation = inv(provider_id, 'model'), messages = { secret },
  provider_options = { api_key = secret }, context_watermark = 9, system = secret }
local function delta(extra)
  local body = provider.event { request_id = provider_id, provider = 'mock-plugin', conversation_id = 'c',
    event = 'reasoning_delta', text = 'thinking', usage = secret, context = secret }
  for key, field in pairs(extra or {}) do body[key] = field end
  return body
end

local prepare_empty = install(expected)
resume_start()
drops(invoke_request, 'mag', { historical = true })
drops(graph.run_started { run_id = 'run', scope = 'r1', session_id = 'current', principal = 'lead' }, 'mag',
  { historical = true })
drops(invoke_request, 'mag') -- live but not active; not deferred
local opened = sessions.resume_ended(expected)
opened.replayed = 0
local opening_body = sessions.session_start(expected)
opening_body.from_resume = true
prepare_empty({}, {type = 'event', from = 'sessions', ts = 'stamp', body = opening_body},
  {type = 'event', from = 'sessions', ts = 'stamp', body = opened})
event(opened, 'sessions')
event(graph.actor_spawned { run_id = 'run', id = 'model' }, 'mag')
drops(invoke_request, 'mag') -- no live run binding survived replay
emits(graph.run_started { run_id = 'run', scope = 'r1', session_id = 'current', principal = 'lead' }, 'mag')
for _, pair in ipairs { { 'model', 'llm' }, { 'tools', 'run-tool' } } do
  emits(graph.actor_spawned { run_id = 'run', id = pair[1], factory = pair[2] }, 'mag')
end
emits(graph.run_started { run_id = 'other', scope = 'r2', session_id = 'current', principal = 'lead' }, 'mag')
emits(graph.actor_spawned { run_id = 'other', id = 'model', factory = 'llm' }, 'mag')
local state = { runs = {} }
for _, spawn in ipairs { { 'run', 'model', 'llm' }, { 'run', 'tools', 'run-tool' }, { 'other', 'model', 'llm' } } do
  state = run_panel.run_started(state, { run_id = spawn[1] }, 1)
  state = run_panel.actor_spawned(state, { run_id = spawn[1], id = spawn[2], factory = spawn[3] }, 1)
end
local reducers = {
  [provider.invoke_requested.kind] = preview.call_started, [gate_invoke.kind] = preview.call_started,
  [provider.event.kind] = preview.provider_event,
  [tool.stream.kind] = preview.tool_event, [tool.result.kind] = preview.tool_event,
}
local function reduce(body) state = reducers[body.kind](state, body, 2) end

drops(delta {}, 'conversation-manager')
drops(invoke_request, 'conversation-manager')
drops(invoke_request, 'mag', { historical = true })
drops(invoke_request, 'mag', { target = 'nefor-tui' })
local unknown = provider.invoke_requested(invoke_request)
unknown.provider = 'other-provider'
drops(unknown, 'mag')
local bad = provider.invoke_requested(invoke_request)
bad.invocation = inv(provider_id, 'model', { run_id = 'other', run_scope = 'r2' })
drops(bad, 'mag')
bad.invocation = inv(provider_id, 'missing')
drops(bad, 'mag')
local start = emits(invoke_request, 'mag')
exact(start, { kind = true, request_id = true, provider = true, conversation_id = true, invocation = true })
exact(start.invocation, { capability_id = true, actor_id = true, run_id = true, run_scope = true })
reduce(start)
drops(invoke_request, 'mag')
drops(delta {}, 'mock-plugin')
drops(delta { conversation_id = 'different' }, 'conversation-manager')
drops(delta { provider = 'different' }, 'conversation-manager')
drops(delta { request_id = 'r2/cap-1' }, 'conversation-manager')
drops(delta { invocation = inv(provider_id, 'model', { run_id = 'other' }) }, 'conversation-manager')
drops(delta {}, 'conversation-manager', { historical = true })
drops(provider.event_reported(delta {}), 'mock-plugin')
local reasoning = emits(delta {}, 'conversation-manager')
exact(reasoning, { kind = true, request_id = true, provider = true, conversation_id = true, event = true, text = true })
reduce(reasoning)
reduce(emits(delta { event = 'text_delta', text = 'answer' }, 'conversation-manager'))
reduce(emits(delta { event = 'tool_call', id = tool_id, name = 'check', arguments = { path = 'fixture' } }, 'conversation-manager'))
drops(delta { event = 'completed', result = secret }, 'conversation-manager')
drops(delta {}, 'conversation-manager')

local invoke = gate_invoke { id = tool_id, from = 'tools', name = 'check', args = { path = 'fixture' },
  invocation = inv(tool_id, 'tools', { tool_slot = { firing_id = 'firing:1', index = 1, extra = secret } }),
  file_approval = 2, approval_policy = 'Default', context = secret, credentials = secret }
local result = tool.result { id = tool_id, name = 'check', output = 'done', credential = secret, prepared = secret }
local stream = tool.stream { id = tool_id, stream = 'stdout', text = 'live', native_request = secret }
drops(result, 'custom-gate')
drops(invoke, 'custom-gate')
drops(tool.addressed('bogus', tool.invoke)(invoke), 'mag')
drops(tool.invoke(invoke), 'mag')
local wrong = gate_invoke(invoke)
wrong.id = provider_id
drops(wrong, 'mag')
wrong.id = 'gate-private/17'
drops(wrong, 'mag')
local call = emits(invoke, 'mag')
exact(call, { kind = true, gate = true, id = true, name = true, args = true, invocation = true })
exact(call.invocation.tool_slot, { firing_id = true, index = true })
reduce(call)
drops(invoke, 'mag')
drops(result, 'basic-tools')
drops(stream, 'basic-tools')
drops(tool.addressed('custom-gate', tool.result)(result), 'custom-gate')
local wrong_stream = tool.stream(stream)
wrong_stream.invocation = inv(tool_id, 'tools', { run_id = 'other' })
drops(wrong_stream, 'custom-gate')
local gated_chunk = emits(stream, 'custom-gate')
exact(gated_chunk, { kind = true, id = true, stream = true, text = true })
reduce(gated_chunk)
local done_tool = emits(result, 'custom-gate')
exact(done_tool, { kind = true, id = true, output = true })
reduce(done_tool)
drops(stream, 'custom-gate')
drops(result, 'custom-gate')

local ps = preview.node(state, 'run', 'model').streams.provider
assert(#ps == 3 and ps[1].value.kind == 'reasoning' and ps[1].value.text == 'thinking')
assert(ps[2].value.kind == 'assistant' and ps[2].value.text == 'answer')
assert(ps[3].value.value.id == tool_id and ps[3].value.value.arguments.path == 'fixture')
assert(next(preview.node(state, 'other', 'model').streams) == nil)
local ts = preview.node(state, 'run', 'tools').streams.capability
assert(#ts == 3 and ts[1].value.kind == 'tool_call' and ts[1].batch_id == 'firing:1')
assert(ts[2].value.kind == 'stdout' and ts[2].value.text == 'live')
assert(ts[3].value.kind == 'tool_result' and ts[3].value.value.output == 'done')
for _, item in ipairs(ts) do assert(item.capability_id == tool_id and item.batch_id == 'firing:1') end
print('private live previews: installed fold, natural provider/gate fields, correlation, replay and TUI state passed')
