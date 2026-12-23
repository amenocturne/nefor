local _, _, fixture = table.unpack(nefor.runtime.argv)
local command = {fixture, 'owned-membership-peer'}
local second = assert(nefor.spawn {
    command = command,
    on_exit = function(code)
        assert(code == 19)
        nefor.engine.send('membership-done')
    end,
})
local first = assert(nefor.spawn {
    command = command,
    on_exit = function(code)
        assert(code == 19)
        assert(second:write('finish'))
    end,
})
fixture_finish_on('membership-done')
fixture_subscribe(function(row)
    if row.payload == 'membership-start' then assert(first:write('finish')) end
end)
nefor.engine.send('membership-start')
