local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path

local payloads = {}
local function encode(value)
  payloads[#payloads + 1] = value
  return tostring(#payloads)
end
local function decode(payload) return assert(payloads[tonumber(payload)]) end
local fold, stdout, connector_exit, outputs, shutdowns, reject_write
nefor = {
  json = { encode = encode, decode = decode },
  log = { error = function() end },
  engine = { check_frame = function() return true end, check_ncp_envelope = function() return true end,
    now = function() return 'stamp' end,
    send = function(payload, target)
      assert(target == 'sessions' and decode(payload).body.kind == 'sessions.flush_requested')
    end },
  bus = { on_fold = function(f) fold = f end, on_event = function() end },
  process = { connect_unix_lines = function(channel, receive, closed)
    assert(channel == 'channel')
    stdout, connector_exit = receive, closed
    return function(line)
      local update = decode(line:sub(1, -2))
      assert(update.kind == 'view')
      if reject_write == update.root.content then return nil, 'broken pipe' end
      return true
    end
  end },
}
local frontend = require('frontend.example_agent')
local history = require('libs.lead-workflow.terminal-history')
local replay = require('libs.sessions.replay')
local session = require('nefor.session_protocol')
local graph = require('nefor.graph_protocol')
local restore = require('frontend.chat.restore_contract')
local terminal_mag = require('nefor.terminal_mag')
local expected = { session_id = 'session', producer_id = 'new', request_id = 'request', resume_id = 'resume' }
local function frame(body, from, flags)
  local env = { type = 'event', from = from or 'sessions', ts = 'stamp', body = body }
  local entry = flags or {}
  entry.origin, entry.payload = 'step', encode(env)
  return entry, env
end

local function setup(empty)
  outputs, shutdowns, reject_write = {}, 0, nil
  local owner = history.new(64, function() return {} end)
  local function adopt(entry)
    owner.observe(entry, decode(entry.payload))
  end
  local requests, notices, cancels = 0, 0, 0
  local screen = frontend.new {
    model = {
      initial_state = '',
      view = function(state) return { kind = 'text', content = state } end,
      update = function(_, message)
        outputs[#outputs + 1] = { from = message._event_source, body = message }
        return message.kind, {}
      end,
    },
    channel = 'channel' , tool_gate = 'gate', provider_peers = {},
    expected_opening = expected, validate_import = function() end,
    sessions = { producer_id = function() return expected.producer_id end,
      current_id = function() return expected.session_id end },
    shutdown = function() shutdowns = shutdowns + 1 end,
    when_terminal_projection_ready = function(identity, receive)
      requests = requests + 1
      local cancel = owner.when_ready(identity, function(adopted, rows)
        notices = notices + 1
        for key in pairs(expected) do
          local wrong = restore.identity(adopted)
          wrong[key] = 'wrong'
          local count = #outputs
          receive(wrong, rows)
          assert(#outputs == count, 'accepted mismatched projection ' .. key)
        end
        receive(adopted, rows)
        receive(adopted, rows) -- even duplicate callbacks cannot write twice
      end)
      if cancel then return function() cancels = cancels + 1; cancel() end end
    end,
  }
  local rows = { (frame(session.session_start { session_id = 'session', producer_id = 'old' }, nil,
    { historical = true })) }
  if not empty then
    local id = 'mag-run-terminal'
    rows[2] = frame(graph.execute { run_id = id, id = id, session_id = 'session',
      run_name = 'terminal', principal = 'subagent' }, 'lead-workflow', { historical = true, target = 'mag' })
    rows[3] = frame(graph.run_started { run_id = id, session_id = 'session',
      run_name = 'terminal', principal = 'subagent' }, 'mag', { historical = true })
    rows[4] = frame(graph.run_result { run_id = id, in_reply_to = id, status = 'completed',
      output = 'must not cross' }, 'mag', { historical = true })
  end
  local start = session.session_start(expected)
  start.from_resume, start.from_import = true, true
  local opening, envelope = frame(start)
  local done = session.resume_ended(expected)
  done.replayed = #rows
  local done_entry, done_envelope = frame(done)
  screen.prepare_import(rows, envelope, done_envelope)
  screen.start()
  for _, entry in ipairs(rows) do fold(entry); adopt(entry) end
  fold(opening)
  adopt(opening)
  assert(#outputs == 0)
  return adopt, done_entry, function() return requests, notices, cancels end
end

for _, owner_first in ipairs { false, true } do
  local adopt, done, counts = setup()
  if owner_first then
    adopt(done)
    assert(#outputs == 0 and counts() == 0)
    fold(done)
  else
    fold(done)
    assert(#outputs == 2 and counts() == 1, 'conversation completion must not wait for terminal MAG')
    for key in pairs(expected) do
      local wrong = session.resume_ended(expected)
      wrong[key] = 'wrong'
      adopt(frame(wrong))
    end
    assert(#outputs == 2)
    adopt(done)
  end
  fold(done); adopt(done)
  local requests, notices = counts()
  assert(requests == 1 and notices == 1 and #outputs == 3, 'missing or duplicated terminal receipt')
  assert(outputs[1].body.kind == session.session_start.kind and outputs[2].body.kind == session.resume_ended.kind)
  local receipt = outputs[3].body
  assert(outputs[3].from == 'frontend' and receipt.kind == restore.terminal_mag and terminal_mag.valid_rows(receipt.runs))
  assert(replay.same_opening(expected, receipt) and receipt.runs[1].run_id == 'mag-run-terminal')
end

local adopt, done, counts = setup(true)
fold(done); adopt(done); fold(done)
local requests, notices = counts()
assert(requests == 1 and notices == 1 and #outputs == 2, 'empty adoption is ready but carries no receipt')

adopt, done, counts = setup()
reject_write = session.resume_ended.kind
adopt(done); fold(done)
assert(counts() == 0 and #outputs == 2 and shutdowns == 1, 'a failed atomic view stops before terminal projection')

adopt, done, counts = setup()
local failure = session.transition_failed(expected)
failure.operation, failure.message = 'resume', 'cannot reconstruct'
local failed = frame(failure)
fold(failed); adopt(failed); fold(done); adopt(done)
assert(counts() == 0 and #outputs == 0)

for _, stop in ipairs {
  function() fold(frame(session.session_end(expected))) end,
  function() connector_exit('peer closed') end,
  function() stdout(encode { frontend_quit = true }) end,
} do
  adopt, done, counts = setup()
  fold(done)
  stop()
  local count = #outputs
  adopt(done)
  local registered, notified, cancelled = counts()
  assert(registered == 1 and notified == 0 and cancelled == 1 and #outputs == count)
end
print('terminal owner readiness: ok')
