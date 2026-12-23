-- A peer writes many small batches while the composition is slow to read
-- them. Every line must still reach Lua, in order, and the session must live.
local _, dir, fixture = table.unpack(nefor.runtime.argv)
local LINES = 400
local next_seq, slowed = 1, false


local child
local function on_stdout(line)
    if not slowed then
        -- Stall long enough for the peer to write far more than the
        -- broker's executor-bound queue holds.
        slowed = true
        local until_clock = os.clock() + 1.5
        while os.clock() < until_clock do end
    end
    assert(nefor.json.decode(line).seq == next_seq, 'peer line lost or reordered')
    next_seq = next_seq + 1
    if next_seq > LINES then
        local done = assert(io.open(dir .. '/flood-complete', 'w'))
        done:write(tostring(next_seq - 1))
        done:close()
        local ok, err = child:write('done')
        assert(ok, err and err.message)
    end
end

local function on_exit()
    assert(next_seq > LINES, 'flood peer exited before every line was folded')
    fixture_finish()
end

child = assert(nefor.spawn {
    command = {fixture, 'owned-flood-peer', tostring(LINES)},
    on_stdout = on_stdout,
    on_exit = on_exit,
})
