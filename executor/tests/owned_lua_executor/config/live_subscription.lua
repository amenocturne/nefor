local _, dir, fixture = table.unpack(nefor.runtime.argv)
local function mark(name)
    assert(assert(io.open(dir .. '/' .. name, 'w')):close())
end

local repeated = '{"body":{"kind":"fixture.same"}}'
assert(nefor.engine.publish({{ts = '2026-04-23T12:00:00.000Z', origin = 'saved', payload = repeated}}) == 1)
local first, second, raised = {}, {}, {}
local in_lua = false
local function on_stdout(line)
    assert(line == 'begin')
    in_lua = true
    assert(nefor.engine.try_send_indexed(repeated) == 2)
    assert(nefor.engine.try_send_indexed('fence') == 3)
    in_lua = false
end

local function check_last(row, position)
    assert(not in_lua and row.payload == repeated and position == 5)
    assert(table.concat(first) == repeated)
    assert(table.concat(second, '|') == repeated .. '|fence|' .. repeated)
    assert(#raised == 2)
    mark('caught-up-without-append')
    fixture_finish()
end

local function catch_up(row, position)
    assert(not in_lua)
    if position == 4 then
        assert(nefor.json.decode(row.payload).body.kind == "actor.handler_failed")
        return
    end
    second[#second + 1] = row.payload
    if position == 5 then
        in_lua = true
        assert(nefor.bus.on_entry(check_last, position) == 5)
        in_lua = false
    end
end

local function observe(row, position)
    if position == 1 then
        assert(row.payload == repeated)
        mark('snapshot-observed')
    end
end

local function fail_once(row)
    raised[#raised + 1] = row.payload
    if #raised == 1 then error('registration survives a raising handler') end
end

local function register(tail, position)
    if position == 1 then
        assert(nefor.bus.on_entry(observe, 1) == 1)
        nefor.bus.on_event('fixture.same', fail_once)
    elseif tail.payload == repeated then
        tail.payload = 'mutated'
    elseif tail.payload == 'fence' then
        in_lua = true
        nefor.bus.on_event('fixture.*', function(row)
            assert(not in_lua)
            first[#first + 1] = row.payload
        end)
        assert(nefor.engine.try_send_indexed(repeated) == 5)
        assert(nefor.bus.on_entry(catch_up, 2) == 5)
        assert(#first == 0 and #second == 0)
        in_lua = false
    end
end
fixture_subscribe(register)

assert(nefor.spawn {
    command = {fixture, 'owned-subscription-peer', dir},
    on_stdout = on_stdout,
})
