-- Both subscriptions must fold the final line before the exit observation.
local folded, subscribed
local rows = 0
fixture_subscribe(function(row)
    rows = rows + 1
    folded = row.payload
end)
nefor.bus.on_entry(function(row) subscribed = row.payload end)
local function on_stdout(line)
    assert(line == 'last result')
    nefor.engine.send(line)
end
local function on_exit(code)
    assert(code == 19)
    assert(folded == 'last result', 'fold did not see the result before exit')
    assert(subscribed == 'last result', 'subscriber did not fold the result before exit')
    assert(rows == 1, 'a live process fact entered the bus')
    local _, dir = table.unpack(nefor.runtime.argv)
    assert(assert(io.open(dir .. '/observation-done', 'w')):close())
    fixture_finish()
end

assert(nefor.spawn {
    command = {'/bin/sh', '-c', [[echo 'last result'; exit 19]]},
    on_stdout = on_stdout,
    on_exit = on_exit,
})
