local executor = nefor.executor
local function delivery()
    return assert(nefor.json.decode(assert(executor.next_delivery()))).body
end

local total, effects = 0, 0
for _ = 1, 2 do
    local input = delivery()
    total = total + input.delta
    -- History is delivered to the same fold, not to the effect path.
    if not input.historical then
        effects = effects + 1
        local position, kind, reason = executor.append({kind = "fixture.total", total = total})
        assert(position == 3, tostring(kind) .. ": " .. tostring(reason))
    end
end
assert(total == 12 and effects == 1)
