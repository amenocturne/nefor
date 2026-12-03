local engine = nefor.engine
local payload = '  {"raw": "ø"}  ' .. string.char(0) .. 'tail'
local function raised(fn, message, ...)
    local result = table.pack(pcall(fn, ...))
    assert(result.n == 2 and result[1] == false)
    assert(tostring(result[2]):find(message, 1, true), tostring(result[2]))
    return result[2]
end
local function sends()
    -- Publication preflight must check native framing without appending or delivering.
    local checked = table.pack(engine.check_frame(payload .. '\n'))
    assert(checked.n == 2 and checked[1] == true and checked[2] == nil)
    local refused = table.pack(engine.check_frame('a\nb'))
    assert(refused.n == 2 and refused[1] == nil)
    assert(refused[2].code == 'invalid_framing' and refused[2].message == 'invalid_framing: embedded LF')
    local oversized = table.pack(engine.check_frame(string.rep('x', 16777216)))
    assert(oversized.n == 2 and oversized[1] == nil and oversized[2].code == 'frame_too_large')
    raised(engine.send, 'nefor.engine.send: payload required')
    raised(engine.try_send, 'payload must be a string (got integer)', 12)
    raised(engine.try_send_indexed, 'target must be a string or nil (got boolean)', payload, false)
    raised(engine.try_send, 'plugin name "engine" is reserved', payload, 'engine')
    raised(engine.try_send_indexed, 'plugin name must not be empty', payload, '')
    local bad = raised(engine.send, 'invalid_framing: embedded LF', 'a\nb')
    assert(engine.error_kind(bad) == 'invalid_framing')
    local invalid = table.pack(engine.try_send('a\nb\n', 'peer'))
    assert(invalid.n == 2 and invalid[1] == nil and type(invalid[2]) == 'table')
    assert(invalid[2].code == 'invalid_framing' and invalid[2].message == 'invalid_framing: embedded LF')
    local large = table.pack(engine.try_send_indexed(string.rep('x', 16777216)))
    assert(large.n == 2 and large[1] == nil and type(large[2]) == 'table')
    assert(large[2].code == 'frame_too_large' and large[2].message == 'frame_too_large: 16777217 wire bytes exceeds 16777216')
    assert(select('#', engine.send('plain')) == 0)
    local legacy = table.pack(engine.try_send('truthy', nil))
    assert(legacy.n == 2 and legacy[1] == true and legacy[2] == nil)
    local indexed = table.pack(engine.try_send_indexed(payload .. '\n', 'peer', 'ignored'))
    assert(indexed.n == 2 and math.type(indexed[1]) == 'integer' and indexed[1] == 4 and indexed[2] == nil)
    -- Valid native bytes whose JSON wrapper exceeds the ordinary wire limit.
    assert(engine.try_send_indexed(string.rep(string.char(0), 3 * 1024 * 1024)) == 5)
end
