return function(frame)
    if frame.position == 1 then
        local batch = {{ts = nefor.engine.now(), origin = "controlled-lua",
            payload = "fixture.unconfirmed"}}
        local ok, err = pcall(nefor.engine.publish, batch)
        assert(not ok and tostring(err):find("bus outcome unknown: disconnected", 1, true), tostring(err))
        local retry, retry_err = pcall(nefor.engine.publish, batch)
        assert(not retry and tostring(retry_err):find("not submitted", 1, true), tostring(retry_err))
    elseif frame.position == 2 then
        assert(frame.row.payload == "disconnected")
    else
        assert(frame.position == 3 and frame.row.origin == "controlled-lua")
        assert(frame.row.payload == "fixture.unconfirmed")
    end
    return false
end
