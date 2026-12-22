local _, _, fixture = table.unpack(nefor.runtime.argv)
local function names()
    local connected = nefor.engine.plugins()
    table.sort(connected)
    return table.concat(connected, ',')
end
assert(names() == '')
for _, name in ipairs({'z-first', 'a-second'}) do
    local spec = {name = name, command = {fixture, 'owned-membership-peer'}}
    nefor.plugins.spawn(spec)
    assert(not pcall(nefor.plugins.spawn, spec))
end
-- A spawn is an engine operation, not a registration for after init.
assert(names() == 'a-second,z-first')
assert(nefor.engine.publish({{ts = nefor.engine.now(), origin = 'step', payload = 'membership-start'}}) == 1)

local cursor = 0
function dispatch(log)
    for i = cursor + 1, #log do
        if log[i].payload == 'membership-start' then
            assert(names() == 'a-second,z-first')
            local ok, err = nefor.engine.deliver('z-first', 'finish')
            assert(ok, err and err.message)
        end
        cursor = i
    end
end

local expected_exit = 'z-first'
function on_process_observation(observation)
    assert(observation.kind == 'exit' and observation.peer == expected_exit)
    assert(observation.outcome.kind == 'exit_code' and observation.outcome.code == 19)
    if observation.peer == 'z-first' then
        assert(names() == 'a-second')
        expected_exit = 'a-second'
        local ok, err = nefor.engine.deliver('a-second', 'finish')
        assert(ok, err and err.message)
    else
        assert(names() == '')
        expected_exit = nil
        fixture_finish_on('membership-done')
        assert(nefor.engine.try_send_indexed('membership-done') == 2)
    end
end
