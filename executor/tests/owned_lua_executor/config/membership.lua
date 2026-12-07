local _, _, fixture = table.unpack(nefor.runtime.argv)
local function names()
    local connected = nefor.engine.plugins()
    table.sort(connected)
    return table.concat(connected, ',')
end
assert(names() == '')
for _, name in ipairs({'z-first', 'a-second'}) do
    nefor.plugins.spawn({name = name, command = {fixture, 'owned-membership-peer'}})
end
assert(names() == '')

local cursor = 0
function dispatch(log)
    for i = cursor + 1, #log do
        local payload = log[i].payload
        if payload == 'membership-start' then
            assert(names() == 'a-second,z-first')
            nefor.engine.deliver('z-first', 'finish')
        else
            local fact = nefor.json.decode(payload).body
            assert(fact.kind == 'engine.plugin_process_terminated')
            assert(fact.outcome.kind == 'exit_code' and fact.outcome.code == 19)
            if fact.plugin == 'z-first' then
                assert(names() == 'a-second')
                nefor.engine.deliver('a-second', 'finish')
            else
                assert(fact.plugin == 'a-second')
                assert(names() == '')
                assert(nefor.engine.try_send_indexed('membership-done') == i + 1)
            end
        end
        cursor = i
    end
end
