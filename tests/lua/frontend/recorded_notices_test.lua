local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path

local payloads = {}
nefor = { json = { decode = function(payload) return assert(payloads[payload], payload) end } }

local chat = require('nefor.chat_protocol')
local graph = require('nefor.graph_protocol')
local sessions = require('nefor.session_protocol')
local recorded_notices = require('frontend.recorded_notices')

local rows = {}
local function save(from, body, options)
  options = options or {}
  local index = #rows + 1
  local payload = tostring(index)
  payloads[payload] = { type = 'event', from = from, body = body }
  rows[index] = { origin = 'step', target = options.target, payload = payload, historical = not options.live }
  return index
end

local function start(producer, resumed)
  save('sessions', sessions.session_start {
    session_id = 'saved', producer_id = producer, from_resume = resumed or nil,
    resume_id = resumed and ('opening-' .. producer) or nil,
  })
end

local function run(run_id, scope, principal, session_id)
  return graph.run_started { session_id = session_id or 'saved', run_id = run_id, scope = scope, principal = principal }
end

local function notice(id, binding, text, options)
  options = options or {}
  return save(options.from or 'tool-gate', chat.instruction_notice {
    notice_id = id, text = text, path = '/repo/AGENTS.md', dir = options.dir,
    invocation = {
      session_id = binding.session_id, run_id = binding.run_id, run_scope = binding.scope,
      principal = binding.principal, actor_id = 'actor', capability_id = binding.scope .. '/invoke',
    },
  }, options)
end

local lead_a = run('lead-a', 'local-scope', 'lead')
local lead_b = run('lead-b', 'local-scope', 'lead')
local child = run('child-a', 'child-scope', 'subagent')
local other_session = run('other', 'other-scope', 'lead', 'other-session')

start('producer-a')
notice('first', lead_a, 'before the binding')
save('mag', lead_a)
save('mag', child)
notice('first', child, 'child must not consume the ID')
notice('first', lead_a, 'targeted copy', { target = 'chat' })
notice('first', lead_a, 'live copy', { live = true })
notice('first', lead_a, 'non-gate copy', { from = 'mag' })
notice('first', lead_a, '')
local first = notice('first', lead_a, 'first admitted text', { dir = '/repo' })
notice('first', lead_a, 'duplicate in the same producer')
save('engine', { kind = 'chat.message', text = 'old screen update' })
save('mag', other_session)
notice('other-session', other_session, 'not this session')

start('producer-b', true)
notice('stale', lead_a, 'previous producer must not supply a binding')
notice('second', lead_b, 'own binding has not occurred yet')
save('mag', lead_b)
notice('first', lead_b, 'duplicate across producers')
local second = notice('second', lead_b, 'second admitted text')

local function project(recorded_rows)
  local event = require('core.event')
  local replay = require('libs.sessions.replay')
  local read = recorded_notices.reader('saved', nil, 'tool-gate')
  local occurrences = {}
  for index, row in ipairs(recorded_rows) do
    if row.historical and replay.broadcast_step(row) then
      local msg = event.decode(row)
      if msg and msg.decoded.type == 'event' then
        local recorded = read(row, msg.decoded)
        if recorded then recorded.row_index = index; occurrences[#occurrences + 1] = recorded end
      end
    end
  end
  return occurrences
end

local function check(occurrences)
  assert(#occurrences == 2, 'expected only the two admitted lead notices')
  local a, b = occurrences[1], occurrences[2]
  assert(a.row_index == first and a.notice_id == 'first' and a.text == 'first admitted text')
  assert(a.path == '/repo/AGENTS.md' and a.dir == '/repo')
  assert(b.row_index == second and b.notice_id == 'second' and b.text == 'second admitted text')
  assert(b.path == '/repo/AGENTS.md' and b.dir == b.path)
end

check(project(rows))
check(project(rows))
assert(#project({ rows[second] }) == 0, 'bindings must not survive the projection call')
print('recorded_notices: lead admission, ordered deduplication, and historical producer scope reuse passed')
