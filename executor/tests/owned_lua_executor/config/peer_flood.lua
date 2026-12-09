-- A peer writes many small batches while the composition is slow to read
-- them. Every line must still reach Lua, in order, and the session must live.
local _, dir, fixture, config_dir = table.unpack(nefor.runtime.argv)
local lua_root = config_dir .. '/../../../../lua/'
package.path = lua_root .. '?.lua;' .. lua_root .. '?/init.lua;' .. package.path
local ncp = require('core.ncp')
ncp.set_protocol_name("fixture-config")
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch

local LINES = 400
local next_seq, slowed = 1, false

function dispatch(log)
    ncp.dispatch(log, function() return false end)
end

ncp.spawn({
    name = 'flood-peer',
    command = {fixture, 'owned-flood-peer', tostring(LINES)},
    from_plugin = function(envs)
        if not slowed then
            -- Stall long enough for the peer to write far more than the
            -- broker's executor-bound queue holds.
            slowed = true
            local until_clock = os.clock() + 1.5
            while os.clock() < until_clock do end
        end
        for _, env in ipairs(envs) do
            assert(env.body.seq == next_seq, 'peer line lost or reordered')
            next_seq = next_seq + 1
        end
        if next_seq > LINES then
            local done = assert(io.open(dir .. '/flood-complete', 'w'))
            done:write(tostring(next_seq - 1))
            done:close()
            nefor.engine.deliver('flood-peer', 'done')
        end
    end,
})

function on_process_observation(observation)
    assert(observation.kind == 'exit' and observation.peer == 'flood-peer')
    assert(next_seq > LINES, 'flood peer exited before every line was folded')
    fixture_finish()
end
