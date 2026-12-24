local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. package.path
local shutdown_module = require('runtime.shutdown')

-- Builds a shutdown with fake effects; `refuse` names peers whose close fails, and
-- `starting` those that haven't said hello.
local function setup(refuse, starting)
  local log = { closed = {}, killed = {}, exited = nil, finished = 0, notices = {} }
  nefor = { json = { encode = function(value) return value end }, engine = {
    now = function() return 0 end,
    send = function(message) log.notices[message.body.kind] = true end,
    defer = function(run) run() end,
    close = function(peer)
      if refuse[peer] then return nil, { code = 'unavailable', message = peer } end
      log.closed[#log.closed + 1] = peer
      return true
    end,
    exit = function(code) log.exited = code end,
  }, bus = { on_event = function(kind, hear)
    if not (starting and starting[kind:match('^(.*)%.hello$')]) then hear() end
  end } }
  local s = shutdown_module.new('mag', function() end, function(done) log.finished = log.finished + 1; done(true) end)
  for _, peer in ipairs({ 'mag', 'basic-tools', 'tool-gate' }) do
    s.started(peer, { close = function() return nefor.engine.close(peer) end,
      kill = function() log.killed[#log.killed + 1] = peer; return true end })
  end
  return s, log
end

-- Normal order: the graph host first, then its dependencies, then the journal.
local s, log = setup({})
s.stop(0)
s.stop(1)
assert(#log.closed == 1 and log.closed[1] == 'mag')
s.exited('mag')
assert(#log.closed == 3 and log.exited == nil)
s.exited('basic-tools')
s.exited('tool-gate')
assert(log.finished == 1 and log.exited == 0)

-- One that hasn't started yet is killed, and the rest goes as always.
s, log = setup({}, { mag = true })
s.stop(0)
assert(#log.closed == 0 and #log.killed == 1 and log.killed[1] == 'mag')
s.exited('mag')
assert(#log.closed == 2 and #log.killed == 1)

-- A dependency that already exited refuses its close: the others still get
-- EOF, and the journal is sealed once the rest have exited.
s, log = setup({ ['basic-tools'] = true })
s.stop(130)
s.exited('mag')
assert(#log.closed == 2 and log.exited == nil)
s.exited('tool-gate')
assert(log.finished == 1 and log.exited == 130)
s.exited('basic-tools')
assert(log.finished == 1, 'a late exit of a refused peer changes nothing')

-- A graph host that already exited goes straight to its dependencies.
s, log = setup({ mag = true })
s.stop(0)
assert(#log.closed == 2)
s.exited('basic-tools')
s.exited('tool-gate')
assert(log.finished == 1 and log.exited == 0)

-- Every close refused: nothing to wait for, so the journal is sealed at once.
s, log = setup({ mag = true, ['basic-tools'] = true, ['tool-gate'] = true })
s.stop(1)
assert(log.finished == 1 and log.exited == 1)

-- A file process can die while MAG still needs it. Either process can also
-- crash after accepting EOF. In both cases its waiters must hear the loss.
package.path = root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path
local function crash(peer, phase)
  local shutdown, trace = setup({})
  local actions, gate, graphs = {}, {}, {}
  local observe = require('runtime.process_loss') {
    shutdown = shutdown, providers = {},
    tools = {
      files = { name = 'basic-tools', dependency_lost = function() end },
      actions = { process_lost = function(name) actions[name] = true end },
      gate = { name = 'tool-gate', deliver = function(_, body) gate[body.kind] = true end },
    },
    mag = { deliver = function(body) graphs[body.kind] = true end },
  }
  local function clean(name) shutdown.exited(name) end
  if phase ~= 'running' then shutdown.stop(0) end
  if peer == 'basic-tools' and phase == 'closed' then clean('mag') end
  assert(shutdown.input_closed(peer) == (phase == 'closed'))
  observe(peer, 3, shutdown.stopping())
  shutdown.exited(peer)
  if phase == 'running' and peer == 'mag' then shutdown.stop(1) end
  assert(actions[peer])
  if peer == 'mag' then
    assert(trace.notices['agentic_loop.mag_lost'])
    clean('basic-tools')
  else
    assert(gate['tool.file_source_lost'] and graphs['mag.tool_dependency_lost'])
    if phase == 'running' then shutdown.stop(0) end
    if phase ~= 'closed' then clean('mag') end
    assert(not trace.notices['agentic_loop.mag_lost'])
  end
  clean('tool-gate')
  assert(trace.finished == 1 and trace.exited ~= nil)
end
for _, peer in ipairs({ 'mag', 'basic-tools' }) do
  crash(peer, 'running')
  crash(peer, 'closed')
end
crash('basic-tools', 'draining-mag')
