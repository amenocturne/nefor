local executor = nefor.executor
local marker = executor.next_log()
if marker.phase == "historical" then
    assert(marker.position == 1)
    marker = executor.next_log()
    assert(marker.through == 1)
end
assert(marker.phase == "snapshot_end")
local position, kind, reason = executor.append({kind = "fixture.unconfirmed", value = 12})
assert(position == nil and kind == "unknown", tostring(position) .. ": " .. tostring(kind))
if reason == "deadline" then
    local live = executor.next_log()
    assert(live.phase == "live" and live.position == 1 and live.row.payload == reason)
else
    assert(reason == "disconnected", reason)
    assert(not pcall(executor.next_log))
    local retry, status = executor.append({kind = "fixture.unsafe_after_loss"})
    assert(retry == nil and status == "not_submitted")
end
