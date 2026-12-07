local executor = nefor.executor
local function fold(frame)
    return assert(nefor.json.decode(frame.row.payload)).body.delta
end

local pos, status = executor.append({kind = "fixture.before_boot"})
assert(pos == nil and status == "not_submitted")
local history, receipt
return function(frame)
    if frame.phase == "historical" then
        assert(frame.position == 1 and history == nil)
        assert(frame.row.origin == "mock-input" and frame.row.target == "saved-target")
        local position, kind = executor.append({kind = "fixture.repeat"})
        assert(position == nil and kind == "not_submitted")
        history = fold(frame)
    elseif frame.phase == "snapshot_end" then
        assert(history == 5 and frame.through == 1)
    elseif frame.position == 2 then
        assert(frame.phase == "live" and frame.row.origin == "step")
        local total = history + fold(frame)
        assert(total == 12)
        local position, kind, reason = executor.append({kind = "fixture.total", total = total})
        assert(position == 3, tostring(kind) .. ": " .. tostring(reason))
        receipt = position
    else
        assert(frame.phase == "live" and frame.position == receipt)
        assert(assert(nefor.json.decode(frame.row.payload)).body.kind == "fixture.total")
        return true
    end
    return false
end
