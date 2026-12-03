local executor = nefor.executor
local function fold(frame)
    return assert(nefor.json.decode(frame.row.payload)).body.delta
end

local history = executor.next_log()
assert(history.phase == "historical" and history.position == 1)
assert(history.row.origin == "mock-input" and history.row.target == "saved-target")
local position, kind = executor.append({kind = "fixture.repeat"})
assert(position == nil and kind == "not_submitted")
local snapshot = executor.next_log()
assert(snapshot.phase == "snapshot_end" and snapshot.through == 1)
local live = executor.next_log()
assert(live.phase == "live" and live.position == 2 and live.row.origin == "step")
local total = fold(history) + fold(live)
assert(total == 12)
local receipt, status, reason = executor.append({kind = "fixture.total", total = total})
assert(receipt == 3, tostring(status) .. ": " .. tostring(reason))
local own = executor.next_log()
assert(own.phase == "live" and own.position == receipt)
assert(assert(nefor.json.decode(own.row.payload)).body.kind == "fixture.total")
