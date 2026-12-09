local _, dir, fixture = table.unpack(nefor.runtime.argv)
local function fails(call, needle, ...)
    local ok, err = pcall(call, ...)
    assert(not ok and tostring(err):find(needle, 1, true), tostring(err))
    return err
end
local send, batch = nefor.engine.deliver, nefor.engine.deliver_batch
-- Delivery names a running process; before the spawn there is none.
fails(send, 'unavailable', 'delivery-peer', 'boot')
nefor.plugins.spawn({name = 'delivery-peer', command = {fixture, 'owned-delivery-peer', dir}})
local cursor, active = 0, false
function dispatch(log)
    assert(not active)
    for i = cursor + 1, #log do
        local payload = log[i].payload
        if payload == 'route' then
            assert(i == 1)
            active = true
            local missing = fails(send, 'unavailable', 'missing', 'undelivered')
            assert(nefor.engine.error_kind(missing) == 'unavailable', tostring(nefor.engine.error_kind(missing)))
            fails(batch, 'invalid_framing', 'delivery-peer', {'not even the first', 'bad\nline'})
            fails(send, 'frame_too_large', 'delivery-peer', string.rep('x', 16 * 1024 * 1024))
            assert(select('#', send('delivery-peer', ' Ж\0raw \n')) == 0)
            assert(select('#', batch('delivery-peer', {'first', 'second\n'})) == 0)
            -- EOF follows the queued lines, so the peer reads exactly them.
            nefor.engine.close_input('delivery-peer')
            fails(send, 'unavailable', 'delivery-peer', 'after close')
            assert(nefor.engine.try_send_indexed('delivery-done') == 2)
            active = false
        end
    end
    cursor = #log
end

function invoke_from_plugin(source, line)
    assert(source == 'delivery-peer')
    assert(line == 'route')
    nefor.engine.send(line)
end

function on_process_observation(observation)
    assert(observation.kind == 'exit' and observation.peer == 'delivery-peer')
    assert(observation.outcome.kind == 'clean_exit', 'delivery peer saw other bytes')
    fixture_finish()
end
