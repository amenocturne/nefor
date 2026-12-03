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
        -- Only the quiet deadline leaves the stream open. After EOF or
        -- overflow this callback must not receive the buffered live row.
        assert(frame.phase == "live" and frame.position == 1 and frame.row.payload == "deadline")
        return true
    end
    return false
end
