local _, dir, fixture = table.unpack(nefor.runtime.argv)
local function mark(name, text)
    local f = assert(io.open(dir .. '/' .. name, 'w'))
    assert(f:write(text or ''))
    assert(f:close())
end

-- A short timer is pending while every handler appends the next row, as a
-- composition does under a flood of its own events. The timer must get its
-- turn during the flood, not only after it ends.
local LIMIT = 3000
nefor.plugins.spawn({name = 'flood-peer', command = {fixture, 'owned-subscription-peer', dir}})
function invoke_from_plugin_batch(source, lines)
    assert(source == 'flood-peer' and #lines == 1 and lines[1] == 'begin')
    assert(nefor.engine.try_send_indexed('flood-go'))
end

local started, fired, rows = false, false, 0
fixture_subscribe(function(row)
    if started or row.payload ~= 'flood-go' then return end
    started = true
    nefor.process.after(20, function()
        fired = true
        mark('timer-fired', tostring(rows))
        fixture_finish()
    end)
    nefor.bus.on_event('test.flood', function()
        rows = rows + 1
        if fired then return end
        if rows < LIMIT then
            assert(nefor.engine.try_send_indexed('{"body":{"kind":"test.flood"}}'))
        else
            mark('flood-ended')
            fixture_finish()
        end
    end)
    assert(nefor.engine.try_send_indexed('{"body":{"kind":"test.flood"}}'))
end)
