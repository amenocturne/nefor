local executor = nefor.executor
local effect = {kind = "fixture.unconfirmed", value = 12}
local position, kind, reason = executor.append(effect)
assert(position == nil and kind == "unknown", tostring(position) .. ": " .. tostring(kind))
local expected = assert(nefor.json.decode(assert(executor.next_delivery()))).body.deadline_or_eof
assert(reason == expected, tostring(reason))
if expected == "disconnected" then
    local buffered = assert(nefor.json.decode(assert(executor.next_delivery())))
    assert(buffered.body.kind == effect.kind and buffered.body.value == effect.value)
    assert(executor.next_delivery() == nil)
end
