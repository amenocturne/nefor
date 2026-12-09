local history, receipt
return function(frame)
    local row = frame.row
    local body = assert(nefor.json.decode(row.payload)).body
    if frame.position == 1 then
        assert(row.origin == "mock-input" and row.target == "saved-target")
        history = body.delta
    elseif frame.position == 2 then
        local total = history + body.delta
        assert(total == 12)
        local ts = nefor.engine.now()
        receipt = nefor.engine.publish({{ts = ts, origin = "step",
            payload = nefor.json.encode({type = "event", from = "lua-worker", ts = ts,
                body = {kind = "fixture.total", total = total}})}})
        assert(receipt == 3)
    else
        assert(frame.position == receipt and body.kind == "fixture.total")
        return true
    end
    return false
end
