-- While Lua is blocked in a synchronous native call, a peer writes lines
-- larger than a pipe buffer. They arrive afterwards, in order.
local _, dir, fixture = table.unpack(nefor.runtime.argv)
nefor.plugins.spawn({name = 'blocked-peer', command = {fixture, 'owned-blocked-peer', dir}})
local blocked, lines = false, {}
assert(nefor.engine.publish({{ts = nefor.engine.now(), origin = 'step', payload = 'start'}}) == 1)

fixture_subscribe(function(row)
    if row.payload ~= 'start' then return end
    blocked = true
    local result = nefor.engine.exec { '/bin/sh', '-c', [[
        : > "$1/entered"
        for i in $(seq 1 500); do
            test -f "$1/wrote" && exit 0
            sleep 0.01
        done
        exit 1
    ]], 'sh', dir }
    assert(result.code == 0, 'the peer could not finish its writes while Lua was blocked')
    assert(#lines == 0, 'a callback ran inside the blocked call')
    blocked = false
    assert(assert(io.open(dir .. '/released', 'w')):close())
end)

function invoke_from_plugin_batch(source, batch)
    assert(source == 'blocked-peer' and not blocked)
    for _, line in ipairs(batch) do
        assert(line == string.rep(tostring(#lines), 256 * 1024), 'peer line ' .. #lines .. ' changed or reordered')
        lines[#lines + 1] = line
    end
    if #lines == 3 then fixture_finish() end
end
