local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path
nefor = { json = {}, engine = {} }
tui = { now_ms = function() return 100 end }
local init = require('frontend.chat.init')
local history = require('frontend.chat.history')
local persisted
history.load = function() return {} end
history.persist = function() persisted = persisted + 1 end
local session = require('nefor.session_protocol')
local chat = require('nefor.chat_protocol')
local messages = require('frontend.chat.opening_messages')

local function fixture(opening)
  local spec = init.new({ inspector_result_timeout_ms = 137 }, opening)
  local state = spec.initial_state
  assert(state.inspector_result_timeout_ms == 137)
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
    assert(#effects == 2 and effects[1].command.kind == 'scroll_into_view')
    assert(effects[2].body.kind == chat.submitted.kind and effects[2].body.text == text)
    assert(persisted == 1 and next_state.awaiting_answer and #next_state.entries > 0)
  end
  return step, submit, deliver, fresh
end

local function start(deliver, fields)
  return deliver(session.session_start(fields or { session_id = 'first' }))
end

if not arg[2] or arg[2] == 'early-text' then
  local _, submit, deliver, fresh = fixture()
  local effects, state = submit('early draft')
  assert(#effects == 0 and not state.awaiting_answer and #state.entries == 0 and persisted == 0, 'early submit crossed the reducer')
  assert(state.input_value == 'early draft')
  start(deliver)
  fresh('first admitted')
end

if not arg[2] or arg[2] == 'early-new' then
  local _, submit, deliver, fresh = fixture()
  local effects, state = submit('/new')
  assert(#effects == 0 and state.opening == nil, 'early /new must not leave a session that has not opened')
  assert(state.input_value == '/new')
  start(deliver)
  fresh('first admitted')
end

if not arg[2] or arg[2] == 'handoff' then
  local step, submit, deliver, fresh = fixture()
  start(deliver)
  local effects = submit('/new')
  local request = assert(effects[1].request)
  assert(#effects == 1 and effects[1].kind == 'switch_session' and request.resume == nil and request.request_id)
  local sent, state = submit('/model')
  assert(#sent == 0 and state.popup == nil and state.input_value == '/model', 'pending handoff reduced /model')
  assert(#step { kind = 'key.ctrl_d' } == 0, 'quit must not race accepted handoff')

  step, submit, deliver, fresh = fixture { operation = 'new', request_id = request.request_id }
  sent = submit('kept draft')
  assert(#sent == 0 and persisted == 0 and #step { kind = 'key.ctrl_d' } == 0)
  sent, state = start(deliver, { session_id = 'next' })
  assert(#sent == 0 and state.input_value == 'kept draft', 'typing before a new session opens is kept')
  fresh('replacement input')
end

if not arg[2] or arg[2] == 'resume' then
  local _, submit, deliver, fresh = fixture()
  start(deliver)
  assert(submit('/resume bad')[1].request.resume == 'bad')
  local effects, state = deliver({ kind = messages.switch_refused, message = 'invalid import' }, 'frontend')
  assert(#effects == 0 and not state.opening and state.session_id == 'first')
  assert(state.entries[1].title == 'Session switch failed' and state.entries[1].message == 'invalid import')
  fresh('after preflight rejection')

  local step
  step, submit, deliver, fresh = fixture { operation = 'resume', session_id = 'saved', request_id = 'r' }
  assert(#step { kind = 'input.submit', value = 'not reconstructed' } == 0 and persisted == 0)
  deliver({ kind = 'saved_conversation', frames = {}, session_id = 'saved' }, 'frontend')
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

if not arg[2] or arg[2] == 'session-rejected' then
  for _, operation in ipairs { 'new', 'resume' } do
    for _, startup in ipairs { false, true } do
      local step, submit, deliver = fixture { operation = operation, startup = startup }
      step { kind = 'input.changed', value = 'typed too early' }
      local effects, state = deliver({ kind = messages.session_rejected, message = 'recorder failed' }, 'frontend')
      assert(#effects == 0 and not state.opening and not state.session_id)
      assert(state.popup.title == (startup and 'Startup resume failed' or 'Session switch failed'))
      assert(state.popup.body == 'recorder failed' and state.input_value == '', 'rejected fresh draft survived')
      assert(#step { kind = 'input.submit', value = 'must not persist' } == 0 and persisted == 0)
      step { kind = 'key.escape' }
      local retry = submit(operation == 'new' and '/resume saved' or '/new')
      assert(#retry == 1 and retry[1].kind == 'switch_session')
    end
  end
end

if not arg[2] or arg[2] == 'view' then
  nefor.engine.now = function() return '2026-12-09T12:00:00.100Z' end
  nefor.json.mark_array = function(value) return value end
  local chat_shown = require('frontend.terminal_chat').new {}
  local original_tui = tui
  local state = chat_shown.initial_state
  state = chat_shown.update(state, { kind = 'resize', width = 100, height = 30 }, true)
  local opened = session.session_start { session_id = 'first', producer_id = 'recorder' }
  opened._event_source = 'sessions'
  state = chat_shown.update(state, opened)
  local effects
  state, effects = chat_shown.update(state, { kind = 'input.change', target_key = 'input', value = 'ordinary draft' }, true)
  assert(state.input_value == 'ordinary draft' and #effects == 0)
  local function find_input(widget)
    if widget.kind == 'text_input' and widget.key == 'input' then return widget end
    if widget.child then return find_input(widget.child) end
    for _, child in ipairs(widget.children or {}) do
      local found = find_input(child)
      if found then return found end
    end
  end
  local input = find_input(chat_shown.view(state))
  assert(input.value == '' and input.clear_on_submit, 'ordinary editing must not echo the draft')
  persisted = 0
  state, effects = chat_shown.update(state, { kind = 'input.submit', target_key = 'input', value = 'ordinary draft' }, true)
  assert(find_input(chat_shown.view(state)).value == '')
  assert(persisted == 1 and #effects == 2 and effects[1].command.kind == 'scroll_into_view'
    and effects[1].command.key == 'transcript'
    and effects[2].body.kind == chat.submitted.kind and effects[2].body.text == 'ordinary draft')
  assert(tui == original_tui, 'one call of the chat must not change another call’s bindings')
end

if not arg[2] or arg[2] == 'waiting' then
  nefor.engine.now = function() return '2026-12-09T12:00:00.100Z' end
  nefor.json.mark_array = function(value) return value end
  local spec = require('frontend.terminal_chat').new {}
  local function waiting(state, names)
    return (spec.update(state, { kind = messages.waiting_for, names = names, _event_source = 'frontend' }))
  end
  local function shows(widget, text)
    if widget.content == text or widget.child and shows(widget.child, text) then return true end
    for _, child in ipairs(widget.children or {}) do
      if shows(child, text) then return true end
    end
    return false
  end
  local line = '[waiting for git-worktree, mag to start…]'
  local state = waiting(spec.initial_state, { 'git-worktree', 'mag' })
  assert(spec.view(state, nil, true).content == line, 'before the session opens there is only this line')
  local opened = session.session_start { session_id = 'first', producer_id = 'recorder' }
  opened._event_source = 'sessions'
  state = spec.update(state, opened)
  assert(shows(spec.view(state), line), 'the open chat still says it')
  state = waiting(state, {})
  assert(not state.waiting_for and not shows(spec.view(state), line))
end

-- Exercise completion through the actual native-input adapter and the chat.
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
  local spec = require('frontend.terminal_chat').new {}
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
  local spec = require('frontend.terminal_chat').new {}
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
    chat = require('frontend.terminal_chat').new({}, opening),
    connect = function()
      return { send = function(frame) sent[#sent + 1] = frame return true end }
    end,
    fold = function(_, _, reduce_batch) batch = reduce_batch end,
    failed = error,
  }
  local id = { session_id = 'saved', request_id = 'req', producer_id = 'recorder' }
  assert(batch { { from = 'frontend', body = { kind = 'saved_conversation', frames = {}, session_id = id.session_id } } })
  for _, frame in ipairs(sent) do
    assert(not frame.kind:match('^scroll'), 'a restored session must stay at its newest message')
  end
  assert(sent[#sent].kind == 'view' and sent[#sent].root.kind == 'stack', 'the restored session is drawn')
end

if not arg[2] or arg[2] == 'resume-progress' then
  local second = 0
  nefor.engine.now = function() return ('2026-01-01T00:00:%02d.000Z'):format(second) end
  local terminal_chat = require('frontend.terminal_chat')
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
    local spec = terminal_chat.new({}, opening)
    check(spec, spec.initial_state)
    local restoring = spec.initial_state
    second = 0
    assert(spec.view(restoring).content == '[loading session…]')
  end
  local spec = terminal_chat.new {}
  local started = session.session_start { session_id = 'active' }
  started._event_source = 'sessions'
  local state = spec.update(spec.initial_state, started)
  local effects
  state, effects = spec.update(state, { kind = 'input.submit', value = '/resume saved' }, true)
  assert(effects[1].request.resume == 'saved')
  check(spec, state)
end
