local _, dir, fixture = table.unpack(nefor.runtime.argv)
local function refused(call, code, ...)
    local ok, err = call(...)
    assert(ok == nil and err.code == code)
    assert(type(err.message) == 'string' and err.message ~= '')
end
local function queued(ok, err)
    assert(ok == true and err == nil)
end
local send, batch = nefor.engine.deliver, nefor.engine.deliver_batch
local function rejected(message, call, ...)
    local ok, err = pcall(call, ...)
    assert(not ok and tostring(err):find(message, 1, true), tostring(err))
end
rejected('peer required', send)
rejected('payload required', send, 'p')
rejected('peer must be a string', send, 42, 'x')
rejected('payload must be a string', send, 'p', {})
rejected('nefor.engine.deliver', send, 'engine', 'x')
rejected('index 2', batch, 'p', {'first', 2})
-- Delivery names a running process; before the spawn there is none.
refused(send, 'unavailable', 'delivery-peer', 'boot')
nefor.plugins.spawn({name = 'delivery-peer', command = {fixture, 'owned-delivery-peer', dir}})
local cursor, active = 0, false
function dispatch(log)
    assert(not active)
    for i = cursor + 1, #log do
        local payload = log[i].payload
        if payload == 'route' then
            assert(i == 1)
            active = true
            refused(send, 'unavailable', 'missing', 'undelivered')
            refused(batch, 'unavailable', 'missing', {'undelivered'})
            refused(send, 'invalid_framing', 'delivery-peer', 'bad\nline')
            refused(batch, 'invalid_framing', 'delivery-peer', {'not even the first', 'bad\nline'})
            queued(send('delivery-peer', ' Ж\0raw \n'))
            queued(batch('delivery-peer', {'first', 'second\n'}))
            -- EOF follows the queued lines, so the peer reads exactly them.
            nefor.engine.close_input('delivery-peer')
            refused(send, 'unavailable', 'delivery-peer', 'after close')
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
