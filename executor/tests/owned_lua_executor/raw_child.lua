local expected = 1
return function(frame)
    if frame.phase == 'historical' then
        assert(expected == 1 and frame.row.payload == 'replay')
        raised(engine.try_send_indexed, 'not submitted', 'must not run')
    elseif frame.phase == 'snapshot_end' then
        assert(frame.through == 1 and expected == 2)
        sends()
        return false
    else
        assert(frame.phase == 'live' and frame.row.origin == 'step')
        assert(not frame.row.historical)
        if expected == 2 then assert(frame.row.payload == 'plain' and frame.row.target == nil) end
        if expected == 3 then assert(frame.row.payload == 'truthy' and frame.row.target == nil) end
        if expected == 4 then assert(frame.row.payload == payload and frame.row.target == 'peer') end
        if expected == 5 then assert(frame.row.payload == string.rep(string.char(0), 3 * 1024 * 1024)) end
    end
    assert(frame.position == expected)
    expected = expected + 1
    return expected == 6
end
