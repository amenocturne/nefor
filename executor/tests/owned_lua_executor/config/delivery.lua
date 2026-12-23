local _, dir, fixture = table.unpack(nefor.runtime.argv)
local function refused(call, code, ...)
    local ok, err = call(...)
    assert(ok == nil and err.code == code)
    assert(type(err.message) == 'string' and err.message ~= '')
end
local function queued(ok, err)
    assert(ok == true and err == nil)
end
local child
local function send(line) return child:write(line) end
local active = false
fixture_subscribe(function(row, _, i)
    assert(not active)
    if row.payload == 'route' then
        assert(i == 1)
        active = true
        refused(send, 'invalid_framing', 'bad\nline')
        queued(send(' Ж\0raw \n'))
        queued(send('first'))
        queued(send('second\n'))
        -- EOF follows the queued lines, so the peer reads exactly them.
        queued(child:close())
        refused(send, 'unavailable', 'after close')
        assert(nefor.engine.try_send_indexed('delivery-done') == 2)
        active = false
    end
end)

local function on_stdout(line)
    assert(line == 'route')
    nefor.engine.send(line)
end

local function on_exit(code)
    assert(code == 0, 'delivery peer saw other bytes')
    fixture_finish()
end

child = assert(nefor.spawn {
    command = {fixture, 'owned-delivery-peer', dir},
    on_stdout = on_stdout,
    on_exit = on_exit,
})
