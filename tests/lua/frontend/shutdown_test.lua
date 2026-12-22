local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. package.path
local shutdown_module = require('runtime.shutdown')

-- Builds a shutdown with fake effects; `refuse` names peers whose close fails.
local function setup(refuse)
  local log = { closed = {}, exited = nil, finished = 0 }
  local s = shutdown_module.new {
    graph_host = 'mag',
    stop_actors = function(done) done() end,
    close_input = function(peer)
      if refuse[peer] then return nil, { code = 'unavailable', message = peer } end
      log.closed[#log.closed + 1] = peer
      return true
    end,
    finish_journal = function(done) log.finished = log.finished + 1; done(true) end,
    report = function() end,
    exit = function(code) log.exited = code end,
  }
  for _, peer in ipairs({ 'mag', 'basic-tools', 'tool-gate' }) do s.started(peer) end
  return s, log
end

-- Normal order: the graph host first, then its dependencies, then the journal.
local s, log = setup({})
s.stop(0)
assert(#log.closed == 1 and log.closed[1] == 'mag')
s.exited('mag')
assert(#log.closed == 3 and log.exited == nil)
s.exited('basic-tools')
s.exited('tool-gate')
assert(log.finished == 1 and log.exited == 0)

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
