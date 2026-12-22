local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path
nefor = { json = {}, engine = {} }
tui = { now_ms = function() return 100 end, scroll_into_view = function() end, scroll_to = function() end }
local init = require('frontend.chat.init')
local history = require('frontend.chat.history')
local persisted
history.load = function() return {} end
history.persist = function() persisted = persisted + 1 end
local session = require('nefor.session_protocol')
local chat = require('nefor.chat_protocol')
local outcomes = require('frontend.chat.switch_contract')

local function fixture()
  local spec = init.new { local_options = {} }
  local state = spec.initial_state
  persisted = 0
  local function step(message)
    local effects
    state, effects = spec.update(state, message)
    return effects, state
  end
  local function submit(text)
    local _, draft = step { kind = 'input.changed', value = text }
    assert(draft.input_value == text)
    return step { kind = 'input.submit', value = text }
  end
  local function deliver(body, source)
    body._event_source = source or 'sessions'
    return step(body)
  end
  local function fresh(text)
    local effects, next_state = submit(text)
    assert(#effects == 1 and effects[1].body.kind == chat.submitted.kind and effects[1].body.text == text)
    assert(persisted == 1 and next_state.pending and #next_state.entries > 0)
  end
  return step, submit, deliver, fresh
end

local function start(deliver, fields)
  return deliver(session.session_start(fields or { session_id = 'first', producer_id = 'p1' }))
end

if not arg[2] or arg[2] == 'early-text' then
  local _, submit, deliver, fresh = fixture()
  local effects, state = submit('early draft')
  assert(#effects == 0 and not state.pending and #state.entries == 0 and persisted == 0, 'early submit crossed the reducer')
  assert(state.input_value == 'early draft')
  start(deliver)
  fresh('first admitted')
end

if not arg[2] or arg[2] == 'early-new' then
  local _, submit, deliver, fresh = fixture()
  local effects, state = submit('/new')
  assert(#effects == 0 and state.pending_session_transition == nil, 'early /new poisoned first-open correlation')
  assert(state.input_value == '/new')
  start(deliver)
  fresh('first admitted')
end

if not arg[2] or arg[2] == 'handoff' then
  local step, submit, deliver, fresh = fixture()
  start(deliver)
  local effects = submit('/new')
  local handoff = assert(effects[1].body.next_session)
  assert(#effects == 1 and handoff.resume == nil)
  local function blocked_model()
    local sent, state = submit('/model')
    assert(#sent == 0 and state.popup == nil and state.input_value == '/model', 'pending handoff reduced /model')
  end
  blocked_model()
  assert(#step { kind = 'key.ctrl_d' } == 0, 'quit must not race accepted handoff')
  start(deliver, { session_id = 'next', producer_id = 'p2', request_id = 'stale' })
  blocked_model()
  start(deliver, { session_id = 'next', producer_id = 'p2', request_id = handoff.request_id })
  fresh('replacement input')
end

if not arg[2] or arg[2] == 'resume' then
  local step, submit, deliver, fresh = fixture()
  start(deliver)
  local rejected = assert(submit('/resume bad')[1].body.next_session)
  local function rejection(id, producer, source)
    deliver(session.transition_failed { request_id = id, session_id = 'bad', producer_id = producer,
      operation = 'resume', before_activation = true, message = 'invalid import' }, source)
  end
  rejection('stale', 'p1')
  rejection(rejected.request_id, 'stale-producer')
  local effects, state = step { kind = 'input.submit', value = 'pending draft' }
  assert(#effects == 0 and state.pending_session_transition.request_id == rejected.request_id)
  rejection(rejected.request_id, 'p1', 'engine')
  effects, state = step { kind = 'input.submit', value = 'pending draft' }
  assert(#effects == 0 and state.pending_session_transition, 'non-sessions rejection reopened admission')
  rejection(rejected.request_id, 'p1') -- Even an otherwise matching bus frame cannot recover.
  local rejected_frame = {kind = outcomes.preflight_rejected, request_id = rejected.request_id,
    operation = 'resume', session_id = 'bad', producer_id = 'p1', message = 'invalid import'}
  local function preflight(field, value)
    local frame = {}; for k, v in pairs(rejected_frame) do frame[k] = v end
    if field then frame[field] = value end
    deliver(frame, 'frontend')
  end
  preflight('request_id', 'stale')
  preflight('session_id', 'different')
  preflight('producer_id', 'p2')
  effects, state = step { kind = 'input.submit', value = 'pending draft' }
  assert(#effects == 0 and state.pending_session_transition and persisted == 0)
  preflight()
  fresh('after preflight rejection')

  step, submit, deliver, fresh = fixture()
  start(deliver)
  local resume = assert(submit('/resume saved')[1].body.next_session)
  assert(resume.resume == 'saved')
  local opening = { session_id = 'saved', producer_id = 'p2', request_id = resume.request_id,
    from_resume = true, resume_id = 'replay' }
  start(deliver, opening)
  deliver(session.resume_ended { session_id = 'saved', producer_id = 'p2', request_id = 'stale', resume_id = 'replay' })
  assert(#step { kind = 'input.submit', value = 'not reconstructed' } == 0 and persisted == 0)
  deliver(session.resume_ended(opening))
  fresh('after resumed session opened')
end

if not arg[2] or arg[2] == 'quit' then
  local step, _, deliver = fixture()
  local effects = step { kind = 'key.ctrl_d' }
  assert(#effects == 1 and effects[1].kind == 'exit', 'initial quit wrote an ordinary input')
  start(deliver)
  effects = step { kind = 'input.submit', value = '/quit' }
  assert(#effects == 2 and effects[1].body.kind == chat.interrupt_all.kind and effects[2].kind == 'exit')
end

if not arg[2] or arg[2] == 'replacement-failed' then
  for _, operation in ipairs { 'new', 'resume' } do
    local step, submit, deliver = fixture()
    start(deliver)
    local handoff = assert(submit(operation == 'new' and '/new' or '/resume saved')[1].body.next_session)
    local frame = { kind = outcomes.startup_rejected, operation = operation, message = 'recorder failed',
      attempt = { producer_id = 'p2', request_id = handoff.request_id, session_id = handoff.resume,
        resume_id = handoff.resume and 'replay-2' or nil } }
    local function spoof(field, value)
      local msg = {}; for k, v in pairs(frame) do msg[k] = v end
      msg.attempt = {}; for k, v in pairs(frame.attempt) do msg.attempt[k] = v end
      msg.attempt[field] = value
      assert(#deliver(msg, 'frontend') == 0)
      local effects, state = step { kind = 'input.submit', value = 'still blocked' }
      assert(#effects == 0 and state.pending_session_transition.request_id == handoff.request_id
        and state.session_producer_id == 'p1' and persisted == 0)
    end
    spoof('request_id', 'another-request')
    spoof('session_id', 'another-session')
    spoof('producer_id', 'p1')
    spoof('producer_id', nil)
    deliver(frame, 'sessions')
    local effects, state = deliver(frame, 'frontend')
    assert(#effects == 0 and not state.pending_session_transition and not state.session_producer_id)
    assert(state.popup and state.popup.title == 'Session switch failed')
    if operation == 'new' then assert(state.input_value == '', 'rejected fresh draft survived') end
    assert(#step { kind = 'input.submit', value = 'must not persist' } == 0 and persisted == 0)
    assert(#deliver(frame, 'frontend') == 0)
    step { kind = 'key.escape' }
    local retry = assert(submit(operation == 'new' and '/resume saved' or '/new')[1].body.next_session)
    assert(retry.request_id ~= handoff.request_id and retry.recover == frame.attempt)
  end
end

if not arg[2] or arg[2] == 'replacement-stopped' then
  local step, submit, deliver = fixture()
  start(deliver)
  local handoff = assert(submit('/new')[1].body.next_session)
  assert(#submit('unfinished draft') == 0)
  local effects = deliver({ kind = outcomes.replacement_failed, request_id = handoff.request_id,
    operation = 'new', producer_id = 'p2', message = 'replacement stopped' }, 'frontend')
  assert(#effects == 1 and effects[1].kind == 'exit')
  assert(#start(deliver, { session_id = 'next', producer_id = 'p2', request_id = handoff.request_id }) == 0)
  local _, state = step { kind = 'input.submit', value = 'must never submit' }
  assert(state.session_producer_id == 'p1' and persisted == 0 and not state.pending)
end

if not arg[2] or arg[2] == 'view' then
  nefor.engine.now = function() return '2026-12-09T12:00:00.100Z' end
  nefor.json.mark_array = function(value) return value end
  local model = require('frontend.model').new { local_options = {} }
  local original_tui = tui
  local state = model.initial_state
  state = model.update(state, { kind = 'resize', width = 100, height = 30 }, true)
  local opened = session.session_start { session_id = 'first', producer_id = 'recorder' }
  opened._event_source = 'sessions'
  state = model.update(state, opened)
  local effects
  state, effects = model.update(state, { kind = 'input.change', target_key = 'input', value = 'ordinary draft' }, true)
  assert(state.input_value == 'ordinary draft' and #effects == 0)
  local function find_input(widget)
    if widget.kind == 'text_input' and widget.key == 'input' then return widget end
    if widget.child then return find_input(widget.child) end
    for _, child in ipairs(widget.children or {}) do
      local found = find_input(child)
      if found then return found end
    end
  end
  local input = find_input(model.view(state))
  assert(input.value == '' and input.clear_on_submit, 'ordinary editing must not echo the draft')
  persisted = 0
  state, effects = model.update(state, { kind = 'input.submit', target_key = 'input', value = 'ordinary draft' }, true)
  assert(find_input(model.view(state)).value == '')
  assert(persisted == 1 and #effects == 2 and effects[1].command.kind == 'scroll_into_view'
    and effects[1].command.key == 'transcript'
    and effects[2].body.kind == chat.submitted.kind and effects[2].body.text == 'ordinary draft')
  assert(tui == original_tui, 'one model call must not change another call’s bindings')
end

-- Exercise completion through the actual native-input adapter and example model.
do
  local listed = {}
  nefor.engine.now = function() return '2026-01-01T00:00:00.000Z' end
  nefor.fs = { list_dir = function(path)
    listed[#listed + 1] = path
    if path == '.' then
      return {
        {name = '.hidden'}, {name = 'target', is_dir = true}, {name = 'notes', is_dir = true},
        {name = '__pycache__', is_dir = true}, {name = '__init__.py'},
      }
    end
    assert(path == './notes/')
    return { {name = 'other.txt'}, {name = 'alpha.txt'}, {name = 'alpine.txt'} }
  end }
  local spec = require('frontend.model').new { local_options = {} }
  local opened = session.session_start { session_id = 'active', producer_id = 'p1' }
  opened._event_source = 'sessions'
  local state = spec.update(spec.initial_state, opened)
  local function event(kind, value)
    local effects
    state, effects = spec.update(state, {kind = kind, value = value, target_key = 'input'}, true)
    return effects
  end
  nefor.json.mark_array = function(value) return value end
  state = spec.update(state, { kind = 'resize', width = 100, height = 30 }, true)
  event('input.change', 'Read @')
  local matches = state.completion.matches
  assert(#matches == 2 and matches[1].name == 'notes' and matches[2].name == '__init__.py',
    'stock path completion must exclude __pycache__ but keep ordinary directories and Python files')
  local visible = {}
  local function collect_text(widget)
    if widget.kind == 'text' and widget.content then visible[widget.content] = true end
    if widget.child then collect_text(widget.child) end
    for _, child in ipairs(widget.children or {}) do collect_text(child) end
  end
  collect_text(spec.view(state))
  assert(visible['notes/'] and visible['__init__.py'])
  assert(not visible['__pycache__/'] and not visible['__pycache__'])
  event('input.change', 'Read @n')
  assert(state.completion.trigger == '@' and #state.completion.matches == 1)
  assert(state.completion.matches[1].name == 'notes')
  local function replace_draft(before, after)
    local effects = event('key.tab')
    assert(#effects == 1 and state.input_value == after, state.input_value)
    local command = effects[1].command
    assert(command.kind == 'set_value' and command.key == 'input'
      and command.expected == before and command.value == after)
  end
  replace_draft('Read @n', 'Read @notes/')
  event('input.change', 'Read @notes/al')
  assert(#state.completion.matches == 2 and state.completion.matches[1].name == 'alpha.txt')
  event('key.down')
  assert(state.completion.cursor == 2)
  replace_draft('Read @notes/al', 'Read @notes/alpine.txt')
  assert(state.focus == 'prompt' and state.completion.matches[1].name == 'alpine.txt')
  event('input.change', 'Read @notes/a')
  event('key.escape')
  assert(state.completion == nil and state.input_value == 'Read @notes/a')
  assert(#listed == 2 and listed[1] == '.' and listed[2] == './notes/')
  event('input.change', '/')
  assert(state.completion.trigger == '/')
end

if not arg[2] or arg[2] == 'clock' then
  local spec = require('frontend.model').new { local_options = {} }
  local state = {}
  for key, value in pairs(spec.initial_state) do state[key] = value end
  nefor.engine.now = function() return '2026-01-01T00:00:10.000Z' end
  local now = os.time { year = 2026, month = 1, day = 1, hour = 0, min = 0, sec = 10, isdst = false } * 1000
  assert(not spec.needs_tick(state), 'an idle screen shows no clock')
  local run = { run_id = 'worker', principal = 'subagent', started_at_ms = now - 9000, nodes = {} }
  state.runs = { worker = run }
  assert(spec.needs_tick(state), 'a running workflow shows its age')
  run.completed_at_ms = now - 1000
  assert(spec.needs_tick(state), 'a finished run has to leave the panel')
  run.completed_at_ms = now - 5000
  assert(not spec.needs_tick(state))
end

if not arg[2] or arg[2] == 'resume-end' then
  nefor.engine.now = function() return '2026-01-01T00:00:00.000Z' end
  nefor.json.mark_array = function(items) return items end
  nefor.bus = { on_event = function() end }
  nefor.process = { after = function() end }
  local opening = { operation = 'resume', session_id = 'saved', request_id = 'req', startup = true }
  local sent, batch = {}, nil
  require('frontend.actor').install {
    model = require('frontend.model').new({ local_options = {} }, opening),
    connect = function()
      return { send = function(frame) sent[#sent + 1] = frame return true end }
    end,
    fold = function(_, _, reduce_batch) batch = reduce_batch end,
    failed = error,
  }
  local id = { session_id = 'saved', request_id = 'req', producer_id = 'recorder', resume_id = 'import' }
  local started = session.session_start(id)
  started.from_resume = true
  assert(batch { { from = 'sessions', body = started }, { from = 'sessions', body = session.resume_ended(id) } })
  for _, frame in ipairs(sent) do
    assert(not frame.kind:match('^scroll'), 'a restored session must stay at its newest message')
  end
  assert(sent[#sent].kind == 'view' and sent[#sent].root.kind == 'stack', 'the restored session is drawn')
end

if not arg[2] or arg[2] == 'resume-progress' then
  local second = 0
  nefor.engine.now = function() return ('2026-01-01T00:00:%02d.000Z'):format(second) end
  local model = require('frontend.model')
  local function check(spec, state)
    second = 0
    local view = spec.view(state)
    assert(view.kind == 'text' and view.content == '[loading session…]')
    local draft, entries = state.input_value, state.entries
    persisted = 0
    for _, input in ipairs {
      { kind = 'input.change', value = 'must not edit', target_key = 'input' },
      { kind = 'input.submit', value = 'must not submit', target_key = 'input' },
      { kind = 'input.submit', value = '/quit', target_key = 'input' },
      { kind = 'key.ctrl_d' }, { kind = 'key.enter' }, { kind = 'key.escape' },
    } do
      local effects
      state, effects = spec.update(state, input, true)
      assert(#effects == 0 and state.input_value == draft and state.entries == entries and persisted == 0, input.kind)
    end
    local effects
    state, effects = spec.update(state, { kind = 'key.ctrl_c' }, true)
    assert(#effects == 1 and effects[1].kind == 'dispatch_after')
    local warned = '[loading session…]  Press Ctrl+C twice to exit'
    assert(spec.view(state).content == warned)
    state, effects = spec.update(state, effects[1].body)
    assert(#effects == 0 and state.exit_token == nil)
    second = 2
    assert(spec.needs_tick(state) and spec.view(state).content == warned, 'the warning outlives the double press')
    second = 3
    assert(spec.view(state).content == '[loading session…]', 'the warning goes away after three seconds')
    state, effects = spec.update(state, { kind = 'key.ctrl_c' }, true)
    assert(#effects == 1 and effects[1].kind == 'dispatch_after')
    state, effects = spec.update(state, { kind = 'key.ctrl_c' }, true)
    assert(#effects == 1 and effects[1].kind == 'exit', 'quit must not interrupt a session that has not opened')
  end
  for _, startup in ipairs { true, false } do
    local opening = { operation = 'resume', session_id = 'saved', request_id = 'req', startup = startup }
    local spec = model.new({ local_options = {} }, opening)
    check(spec, spec.initial_state)
    local started = session.session_start { session_id = 'saved', request_id = 'req', producer_id = 'recorder',
      resume_id = 'import', from_resume = true }
    started._event_source = 'sessions'
    local restoring = spec.update(spec.initial_state, started)
    assert(restoring.resume_opening)
    check(spec, restoring)
  end
  local spec = model.new { local_options = {} }
  local started = session.session_start { session_id = 'active', producer_id = 'old' }
  started._event_source = 'sessions'
  local state = spec.update(spec.initial_state, started)
  local effects
  state, effects = spec.update(state, { kind = 'input.submit', value = '/resume saved' }, true)
  assert(effects[1].body.next_session.resume == 'saved')
  check(spec, state)
end
