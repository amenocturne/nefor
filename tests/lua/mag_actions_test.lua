package.path = 'lua/?.lua;examples/nefor-agent/?.lua;' .. package.path
local process = require('runtime.mag-actions')
local contracts = require('libs.actions.contracts')

local function actor()
  local sent = {}
  return process.new(function(body) sent[#sent + 1] = body end, 'actions'), sent
end

local function context(run)
  return { scope = 'scope-' .. run, session_id = 'session', principal = 'subagent', conversation_id = 'root' }
end

local function fire(run, firing)
  return { kind = 'graph.node.process_exec', run_id = run, node_id = 'step', firing_id = firing,
    params = { argv = { '/usr/bin/printf', '%s', '$literal' }, cwd = '.',
      timeout = { present = false, milliseconds = 0 } }, context = context(run) }
end

local function reply(request, termination)
  return { kind = 'action.result', caller = process.name, id = request.id,
    output = { stdout = '$literal', stderr = 'warning', termination = termination } }
end

local function done(body, run, firing)
  assert(body.kind == 'graph.node.done' and body.run_id == run and body.node_id == 'step')
  assert(body.firing_id == firing)
  local count = 0
  for _ in pairs(body) do count = count + 1 end
  assert(count == 5 and (body.output == nil) ~= (body.error == nil))
end

do
  local receive, sent = actor()
  receive(fire('a', '1'))
  receive(fire('a', '2'))
  receive(fire('a', '2'))
  receive(fire('a', '3'))
  assert(#sent == 1)
  local first = sent[1]
  assert(first.kind == 'action.request' and first.executor == 'actions' and first.operation == 'process.exec')
  assert(contracts.validate(first.operation, first.args))
  assert(first.args.argv[3] == '$literal' and first.args.cwd == '.' and first.args.timeout.present == false)
  -- The request names its run, so the gate can scope instruction reminders.
  local invocation = first.invocation
  assert(first.from == 'step' and invocation.actor_id == 'step' and invocation.capability_id == first.id)
  assert(invocation.run_id == 'a' and invocation.run_scope == 'scope-a' and first.id:sub(1, 8) == 'scope-a/')
  assert(invocation.session_id == 'session' and invocation.principal == 'subagent')
  assert(invocation.conversation_id == 'root')
  assert(require('libs.chat-emitter').validate_invocation(invocation))
  receive(fire('b', '1'))
  assert(#sent == 2 and sent[2].id ~= first.id)
  receive { kind = 'action.result', caller = 'other', id = first.id, error = 'foreign' }
  receive { kind = 'action.result.pending', caller = process.name, id = first.id }
  receive { kind = 'action.stream', caller = process.name, id = first.id }
  assert(#sent == 2)
  receive(reply(sent[2], { kind = 'signal', signal = 15 }))
  done(sent[3], 'b', '1')
  local signal = sent[3].output.value.termination
  assert(signal.constructor == 'ProcessSignaled' and signal.value.signal == 15)
  local exited = reply(first, { kind = 'code', code = 7 })
  receive(exited)
  done(sent[4], 'a', '1')
  assert(sent[4].output.wire == 'nefor.process.Result')
  local value = sent[4].output.value
  assert(value.stdout == '$literal' and value.stderr == 'warning')
  assert(value.termination.constructor == 'ProcessExited' and value.termination.value.code == 7)
  assert(sent[5].kind == 'action.request' and sent[5].id ~= first.id)
  receive(exited)
  assert(#sent == 5)
  receive(reply(sent[5], { kind = 'code', code = 0 }))
  done(sent[6], 'a', '2')
  assert(sent[6].output.value.termination.value.code == 0)
  receive(reply(sent[7], { kind = 'code', code = 0 }))
  done(sent[8], 'a', '3')
  assert(#sent == 8)
end

for _, reason in ipairs({ 'retired', 'interrupt' }) do
  local receive, sent = actor()
  local cancel = { kind = 'graph.node.cancel', run_id = 'a', node_id = 'step', reason = reason }
  receive(cancel)
  receive(fire('a', '1'))
  receive(fire('a', '2'))
  receive(cancel)
  receive(cancel)
  assert(sent[2].kind == 'action.cancel' and sent[2].executor == 'actions' and sent[2].id == sent[1].id)
  if reason == 'interrupt' then
    done(sent[3], 'a', '1')
    done(sent[4], 'a', '2')
    assert(sent[3].error and sent[4].error and #sent == 4)
  else
    assert(#sent == 2)
  end
  receive(fire('a', '3'))
  local n = #sent
  assert(sent[n].kind == 'action.request' and sent[n].id ~= sent[1].id)
  receive(reply(sent[1], { kind = 'code', code = 0 }))
  assert(#sent == n)
  receive(reply(sent[n], { kind = 'code', code = 0 }))
  done(sent[n + 1], 'a', '3')
end

do
  local receive, sent = actor()
  receive(fire('a', '1'))
  receive { kind = 'action.result', caller = process.name, id = sent[1].id, error = 'spawn failed' }
  done(sent[2], 'a', '1')
  assert(sent[2].error:find('spawn failed', 1, true))
  receive(fire('b', '1'))
  receive(reply(sent[3], { kind = 'code', code = 1.5 }))
  done(sent[4], 'b', '1')
  assert(sent[4].error:find('malformed', 1, true))
end

local function rejected(key, value)
  local receive, sent = actor()
  local invalid = fire('invalid', '1')
  invalid.params[key] = value
  receive(invalid)
  assert(#sent == 1)
  done(sent[1], 'invalid', '1')
  assert(sent[1].error:find(key, 1, true))
end
rejected('argv', {})
rejected('argv', {'true', 2})
rejected('cwd', '')
rejected('timeout', {present=false, milliseconds=1})
for _, ms in ipairs({0, -1, 1.5, '25', 1e20}) do
  rejected('timeout', {present=true, milliseconds=ms})
end

for _, ms in ipairs({25, 9223372036854775807, 9223372036854775000, 9223372036854720000}) do
  local receive, sent = actor()
  local input = fire('bounded', '1')
  input.params.timeout = {present=true, milliseconds=ms}
  input.input = {content='must not become stdin'}
  receive(nefor.json.decode(nefor.json.encode(input)))
  local request = nefor.json.decode(nefor.json.encode(sent[1]))
  assert(request.kind == 'action.request' and request.args.stdin == nil)
  assert(request.args.timeout.present and request.args.timeout.milliseconds == ms)
  assert(math.type(request.args.timeout.milliseconds) == 'integer')
end

do
  local receive, sent = actor()
  for _, id in ipairs({'1', '1', '2', '2'}) do receive(fire('a', id)) end
  assert(#sent == 1)
  receive(reply(sent[1], {kind='code', code=0}))
  done(sent[2], 'a', '1')
  assert(sent[3].kind == 'action.request')
  receive(fire('a', '1'))
  receive(reply(sent[3], {kind='code', code=0}))
  done(sent[4], 'a', '2')
  receive(fire('a', '2'))
  assert(#sent == 4)
  receive(fire('b', '1'))
  assert(sent[5].kind == 'action.request')
  receive(fire('a', '3'))
  receive(fire('a', '4'))
  receive {kind='graph.node.cancel', run_id='a', node_id='step', reason='interrupt'}
  assert(sent[7].kind == 'action.cancel' and sent[7].id == sent[6].id)
  done(sent[8], 'a', '3')
  done(sent[9], 'a', '4')
  for _, id in ipairs({'1', '2', '3', '4'}) do receive(fire('a', id)) end
  assert(#sent == 9)
  receive {kind='graph.node.cancel', run_id='a', node_id='step', reason='retired'}
  receive(fire('a', '1'))
  assert(#sent == 10 and sent[10].kind == 'action.request')
  receive(reply(sent[5], {kind='code', code=0}))
  done(sent[11], 'b', '1')
  receive(fire('b', '1'))
  assert(#sent == 11)
end

-- A shell script and the Git worktree steps go through the same queue.
local function step(kind, params, firing)
  return { kind = kind, run_id = 'w', node_id = kind, firing_id = firing or '1', params = params,
    context = context('w') }
end

do
  local receive, sent = actor()
  receive(step('graph.node.shell_script',
    { script = 'printf hello', cwd = '/repo', timeout = { present = false, milliseconds = 0 } }))
  assert(sent[1].operation == 'shell.script' and sent[1].args.script == 'printf hello')
  receive(reply(sent[1], { kind = 'code', code = 7 }))
  assert(sent[2].output.wire == 'nefor.process.Result')
  assert(sent[2].output.value.termination.value.code == 7)
  receive(step('graph.node.shell_script',
    { script = '', cwd = '/repo', timeout = { present = false, milliseconds = 0 } }, '2'))
  assert(#sent == 3 and sent[3].firing_id == '2' and sent[3].error:find('script', 1, true))
end

do
  local receive, sent = actor()
  local create = { repository = '/repo', path = '/wt', branch = 'topic', base = 'main' }
  receive(step('graph.node.worktree_create', create))
  assert(sent[1].operation == 'git_worktree_create' and sent[1].args.base == 'main')
  assert(contracts.validate(sent[1].operation, sent[1].args))
  local worktree = { repository = '/repo', path = '/wt', branch = 'topic', head = 'abc' }
  receive { kind = 'action.result', caller = process.name, id = sent[1].id, output = { ok = true, worktree = worktree } }
  assert(sent[2].kind == 'graph.node.done' and sent[2].node_id == 'graph.node.worktree_create')
  assert(sent[2].output.wire == 'nefor.worktree.Ready' and sent[2].output.value.head == 'abc')

  receive(step('graph.node.worktree_open', { repository = '/repo', path = '/wt', branch = 'topic' }))
  assert(sent[3].operation == 'git_worktree_open' and sent[3].args.base == nil)
  receive { kind = 'action.result', caller = process.name, id = sent[3].id,
    output = { ok = false, error = { kind = 'branch-mismatch', message = 'wrong branch' } } }
  assert(sent[4].error == 'git_worktree_open: branch-mismatch: wrong branch')

  local missing = { repository = '/repo', path = '/wt', branch = 'topic' }
  receive(step('graph.node.worktree_create', missing, '2'))
  assert(sent[5].error:find('base', 1, true))
  receive(step('graph.node.worktree_open', { repository = '/repo', path = '', branch = 'topic' }, '2'))
  assert(sent[6].error:find('path', 1, true))
end
