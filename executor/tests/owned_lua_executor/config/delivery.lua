local mode, dir, fixture = table.unpack(nefor.runtime.argv)
local function mark(name)
    assert(assert(io.open(dir .. '/' .. name, 'w')):close())
end
local function fails(call, needle, ...)
    local ok, err = pcall(call, ...)
    assert(not ok and tostring(err):find(needle, 1, true), tostring(err))
    return err
end
local send, batch = nefor.engine.deliver, nefor.engine.deliver_batch
fails(send, 'not submitted', 'delivery-peer', 'boot')
if mode == 'delivery-real' then
    nefor.plugins.spawn({name = 'delivery-peer', command = {fixture, 'owned-delivery-peer', dir}})
end
local cursor, active = 0, false
function dispatch(log)
    assert(not active)
    for i = cursor + 1, #log do
        local payload = log[i].payload
        if payload == 'route' then
            assert(i == 1)
            active = true
            if mode == 'delivery-real' then
                local missing = fails(send, 'unavailable', 'missing', 'undelivered')
                assert(nefor.engine.error_kind(missing) == 'unavailable')
                fails(send, 'unavailable', 'config-lua', 'undelivered')
                fails(batch, 'invalid_framing', 'delivery-peer', {'not even the first', 'bad\nline'})
                fails(send, 'frame_too_large', 'delivery-peer', string.rep('x', 16 * 1024 * 1024))
                assert(select('#', send('delivery-peer', ' Ж\0raw \n')) == 0)
                assert(select('#', batch('delivery-peer', {'first', 'second\n'})) == 0)
                assert(nefor.engine.try_send_indexed('delivery-done') >= 2)
            elseif mode == 'delivery-controlled' then
                assert(select('#', send('delivery-peer', 'one')) == 0)
                mark('settled')
            else
                local reason = mode == 'delivery-eof' and 'disconnected' or 'deadline'
                fails(send, 'delivery admission unknown: ' .. reason, 'delivery-peer', 'one')
                mark('unknown')
            end
            active = false
        elseif payload == 'queued' then
            assert(i == 2)
            assert(io.open(dir .. '/settled', 'r')):close()
            mark('ordered')
        end
    end
    cursor = #log
end

function invoke_from_plugin(source, line)
    assert(source == 'delivery-peer')
    assert(line == 'route')
    nefor.engine.send(line)
end
