return function(frame)
    assert(frame.position == 1)
    local result = table.pack(pcall(nefor.engine.try_send_indexed, 'exact  bytes', 'peer'))
    assert(result.n == 2 and result[1] == false, 'unknown must raise, not return admission rejection')
    assert(nefor.engine.error_kind(result[2]) == nil)
    assert(tostring(result[2]):find('bus outcome unknown: ' .. expected_reason, 1, true), tostring(result[2]))
    return true
end
