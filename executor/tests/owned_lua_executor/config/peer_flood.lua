-- A peer writes many small batches while the composition is slow to read
-- them. Every line must still reach Lua, in order, and the session must live.
local _, dir, fixture = table.unpack(nefor.runtime.argv)
local LINES = 400
local next_seq, slowed = 1, false

nefor.plugins.spawn({name = 'flood-peer', command = {fixture, 'owned-flood-peer', tostring(LINES)}})
function invoke_from_plugin_batch(source, lines)
    assert(source == 'flood-peer')
    if not slowed then
        -- Stall long enough for the peer to write far more than the
        -- broker's executor-bound queue holds.
        slowed = true
        local until_clock = os.clock() + 1.5
        while os.clock() < until_clock do end
    end
    for _, line in ipairs(lines) do
        assert(nefor.json.decode(line).seq == next_seq, 'peer line lost or reordered')
        next_seq = next_seq + 1
    end
    if next_seq > LINES then
        local done = assert(io.open(dir .. '/flood-complete', 'w'))
        done:write(tostring(next_seq - 1))
        done:close()
        local ok, err = nefor.engine.deliver('flood-peer', 'done')
        assert(ok, err and err.message)
    end
end

function on_process_observation(observation)
    assert(observation.kind == 'exit' and observation.peer == 'flood-peer')
    assert(next_seq > LINES, 'flood peer exited before every line was folded')
    fixture_finish()
end
