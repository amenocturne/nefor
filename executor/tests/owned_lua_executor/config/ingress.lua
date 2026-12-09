local _, dir, fixture, config_dir = table.unpack(nefor.runtime.argv)
local lua_root = config_dir .. '/../../../../lua/'
package.path = lua_root .. '?.lua;' .. lua_root .. '?/init.lua;' .. package.path
local ncp = require('core.ncp')
ncp.set_protocol_name("fixture-config")
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch

-- A saved row from this peer comes first; positions after it are live.
nefor.engine.publish({{ts = '2026-04-23T12:00:00.000Z', origin = 'step',
    payload = nefor.json.encode({type = 'event', from = 'ingress-peer', body = {kind = 'fixture.input', seq = 0}})}})
nefor.bus.set_resumed_predicate(function(position) return position == 1 end)

local next_seq, historic, in_callback = 1, false, false
-- Every batch reaches Lua in stdin order and none is empty; seq 3, written
-- alone after `finish`, arrives as a one-element batch.
function dispatch(log)
    historic = log[1] and log[1].historical
    assert(not in_callback, 'owner reentered Lua during synchronous admission')
    ncp.dispatch(log, function() return false end)
end

ncp.spawn({
    name = 'ingress-peer',
    command = {fixture, 'owned-ingress-peer'},
    from_plugin = function(envs)
        assert(historic and not in_callback)
        assert(#envs > 0, "empty batch reached Lua")
        assert(envs[1].body.seq ~= 3 or #envs == 1, "the lone line arrived batched with others")
        in_callback = true
        for _, env in ipairs(envs) do
            assert(env.from == 'ingress-peer' and env.body.kind == 'fixture.input')
            assert(env.body.seq == next_seq)
            if next_seq < 3 then
                assert(nefor.engine.try_send_indexed('effect-' .. next_seq) == next_seq + 1)
            end
            next_seq = next_seq + 1
        end
        if next_seq == 3 then
            nefor.engine.defer(function()
                assert(not in_callback, 'defer ran inline')
                assert(nefor.engine.try_send_indexed('deferred') == 4)
                nefor.engine.deliver('ingress-peer', 'finish')
            end)
        elseif next_seq == 4 then
            nefor.engine.deliver('ingress-peer', 'done')
        end
        in_callback = false
    end,
})

function on_process_observation(observation)
    assert(next_seq == 4 and not in_callback)
    assert(observation.kind == 'exit' and observation.peer == 'ingress-peer')
    assert(observation.outcome.kind == 'exit_code' and observation.outcome.code == 19)
    assert(assert(io.open(dir .. '/peer-exited', 'w')):close())
    fixture_finish()
end
