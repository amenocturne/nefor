local _, dir, fixture = table.unpack(nefor.runtime.argv)
local function mark(name)
    assert(assert(io.open(dir .. '/' .. name, 'w')):close())
end
local function publish(n)
    assert(nefor.engine.try_send_indexed(string.format('{"body":{"kind":"test.cascade","seq":%d}}', n)))
end

-- One peer line starts a cascade in which every handler appends the next row.
-- It must run to the end with no further peer traffic, including a subscriber
-- registered mid-cascade that catches up before appending.

local function on_stdout(line)
    assert(line == 'begin')
    assert(nefor.engine.try_send_indexed('cascade-go'))
end

local started = false
fixture_subscribe(function(row)
    if started or row.payload ~= 'cascade-go' then return end
    started = true
    nefor.bus.on_event('test.start', function() publish(1) end)
    local seen = {}
    nefor.bus.on_event('test.cascade', function(entry)
        local n = tonumber(entry.payload:match('"seq":(%d+)'))
        seen[#seen + 1] = n
        if n == 6 then
            local function catch_up(_, position)
                if position == 2 then publish(7) end
            end
            nefor.bus.on_entry(catch_up, 2)
        elseif n < 20 then
            publish(n + 1)
        else
            assert(#seen == 20, 'delivered ' .. #seen .. ' of 20 cascade entries')
            for i = 1, 20 do assert(seen[i] == i) end
            mark('cascade-done')
            fixture_finish()
        end
    end)
    assert(nefor.engine.try_send_indexed('{"body":{"kind":"test.start"}}'))
end)

assert(nefor.spawn {
    command = {fixture, 'owned-subscription-peer', dir},
    on_stdout = on_stdout,
})
