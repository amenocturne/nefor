local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path

local payloads = {}
local function encode(value)
  payloads[#payloads + 1] = value
  return tostring(#payloads)
end
local function decode(payload) return assert(payloads[tonumber(payload)]) end
local stdout, connector_exit, outputs, shutdowns, reject_write
nefor = {
  json = { encode = encode, decode = decode },
  log = { error = function() end },
  engine = { check_frame = function() return true end,
    now = function() return 'stamp' end,
    send = function(payload, target)
      assert(target == 'sessions' and decode(payload).body.kind == 'sessions.flush_requested')
    end },
  bus = { subscribe = function() end, on_event = function() end },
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
local frontend = require('frontend.session')
local history = require('libs.lead-workflow.terminal-history')
local session = require('nefor.session_protocol')
local graph = require('nefor.graph_protocol')
local messages = require('frontend.chat.opening_messages')
local expected = { session_id = 'session', producer_id = 'new', request_id = 'request', resume_id = 'resume' }
local function frame(body, from, flags)
  local env = { type = 'event', from = from or 'sessions', ts = 'stamp', body = body }
  local entry = flags or {}
  entry.origin, entry.payload = 'step', encode(env)
  return entry, env
end

local function setup(empty)
  outputs, shutdowns, reject_write = {}, 0, nil
  local owner = history.new(64)
  local function adopt(entry)
    local row = decode(entry.payload)
    if entry.historical then
      if owner.reads(row.body.kind) then owner.read(row.from, row.body) end

    end
  end
  local requests, notices, cancels = 0, 0, 0
  local screen = frontend.new {
    chat = {
      initial_state = '',
      view = function(state) return { kind = 'text', content = state } end,
      update = function(_, message)
        outputs[#outputs + 1] = { from = message._event_source, body = message }
        return message.kind, {}
      end,
    },
    channel = 'channel' , tool_gate = 'gate', provider_peers = {},
    resuming = true, validate_import = function() end,
    sessions = { producer_id = function() return expected.producer_id end,
      current_id = function() return expected.session_id end },
    shutdown = function() shutdowns = shutdowns + 1 end,
    when_terminal_projection_ready = function(receive)
      requests = requests + 1
      local cancel = owner.when_ready(function(rows)
        notices = notices + 1
        receive(rows)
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
  screen.prepare_import(rows, expected.session_id)
  screen.start()
  for _, entry in ipairs(rows) do adopt(entry) end
  assert(#outputs == 0)
  return owner.rows_ended, function() screen.present(expected.session_id) end, function() return requests, notices, cancels end
end

for _, owner_first in ipairs { false, true } do
  local adopt, done, counts = setup()
  if owner_first then
    adopt()
    assert(#outputs == 0 and counts() == 0)
    done()
  else
    done()
    assert(#outputs == 1 and counts() == 1, 'conversation completion must not wait for terminal MAG')
    adopt()
  end
  local requests, notices = counts()
  assert(requests == 1 and notices == 1 and #outputs == 2, 'missing terminal receipt')
  assert(outputs[1].body.kind == 'saved_conversation')
  local receipt = outputs[2].body
  assert(outputs[2].from == 'frontend' and receipt.kind == messages.saved_runs)
  assert(#receipt.runs == 1 and receipt.runs[1].run_id == 'mag-run-terminal')
end

local adopt, done, counts = setup(true)
done(); adopt()
local requests, notices = counts()
assert(requests == 1 and notices == 1 and #outputs == 1, 'empty adoption is ready but carries no receipt')

adopt, done, counts = setup()
reject_write = 'saved_conversation'
adopt(); done()
assert(counts() == 0 and #outputs == 1 and shutdowns == 1, 'a failed atomic view stops before terminal projection')

for _, stop in ipairs {
  function() connector_exit('peer closed') end,
  function() stdout(encode { frontend_quit = true }) end,
} do
  adopt, done, counts = setup()
  done()
  stop()
  local count = #outputs
  adopt()
  local registered, notified, cancelled = counts()
  assert(registered == 1 and notified == 0 and cancelled == 1 and #outputs == count)
end
print('terminal owner readiness: ok')
