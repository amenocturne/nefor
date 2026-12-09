-- A child writes its last line and exits 19. Dispatch and a bus subscriber
-- must both have folded the published line before the exit observation.
local dispatched, subscribed
local rows = 0
function dispatch(log)
    rows = #log
    dispatched = log[#log].payload
end
nefor.bus.on_entry(function(row) subscribed = row.payload end)
function invoke_from_plugin(peer, line)
    assert(peer == 'witness' and line == 'last result')
    nefor.engine.send(line)
end
function on_process_observation(observation)
    assert(observation.kind == 'exit' and observation.peer == 'witness')
    assert(observation.outcome.kind == 'exit_code' and observation.outcome.code == 19)
    assert(dispatched == 'last result', 'dispatch did not see the result before exit')
    assert(subscribed == 'last result', 'subscriber did not fold the result before exit')
    assert(rows == 1, 'a live process fact entered the bus')
    local _, dir = table.unpack(nefor.runtime.argv)
    assert(assert(io.open(dir .. '/observation-done', 'w')):close())
    fixture_finish()
end
nefor.plugins.spawn({name = 'witness', command = {'/bin/sh', '-c', [[echo 'last result'; exit 19]]}})
