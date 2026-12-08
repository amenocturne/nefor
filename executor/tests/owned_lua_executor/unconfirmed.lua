local executor = nefor.executor
return function(frame)
    if frame.phase == "historical" then
        assert(frame.position == 1)
    elseif frame.phase == "snapshot_end" then
        local position, kind, reason = executor.append({kind = "fixture.unconfirmed", value = 12})
        assert(position == nil and kind == "unknown", tostring(position) .. ": " .. tostring(kind))
        if reason == "disconnected" then
            local retry, status = executor.append({kind = "fixture.unsafe_after_loss"})
            assert(retry == nil and status == "not_submitted")
        else
            assert(reason == "deadline", reason)
        end
    else
        -- EOF prevents another append, not delivery of an already buffered row.
        assert(frame.phase == "live")
        if frame.position == 2 then
            assert(frame.row.payload == "disconnected")
        else
            assert(frame.position == 3 and frame.row.origin == "controlled-lua")
            assert(nefor.json.decode(frame.row.payload).body.kind == "fixture.unconfirmed")
        end
    end
    return false
end
