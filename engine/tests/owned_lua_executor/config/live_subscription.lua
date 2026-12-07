local mode, dir, fixture = table.unpack(nefor.runtime.argv)
local function mark(name)
    assert(assert(io.open(dir .. '/' .. name, 'w')):close())
end
local function fails(register, expected)
    local ok, err = pcall(register, function() mark('unexpected-handler') end)
    assert(not ok and tostring(err):find(expected, 1, true), tostring(err))
end

if mode ~= 'subscription-real' then
    function dispatch(log)
        if log[#log].payload == 'register' then
            local expected = ({
                ['subscription-eof'] = 'attachment outcome unknown: disconnected',
                ['subscription-timeout'] = 'attachment outcome unknown: deadline',
                ['subscription-refused'] = 'attachment refused: invalid request',
            })[mode]
            fails(nefor.bus.on_entry, expected)
            mark('settled')
        elseif log[#log].payload == 'later' then
            mark('later-dispatched')
        end
    end
    return
end

local repeated = '{"body":{"kind":"fixture.same"}}'
nefor.engine.seed_log({{ts = '2026-04-23T12:00:00.000Z', origin = 'saved', payload = repeated}})
nefor.plugins.spawn({name = 'subscription-peer', command = {fixture, 'owned-subscription-peer', dir}})
local first, second, nested, raised = {}, {}, {}, {}
local in_lua = false
function invoke_from_plugin_batch(source, lines)
    assert(source == 'subscription-peer' and #lines == 1 and lines[1] == 'begin')
    in_lua = true
    assert(nefor.engine.try_send_indexed(repeated) == 2)
    assert(nefor.engine.try_send_indexed('fence') == 3)
    in_lua = false
end

function dispatch(log)
    local tail = log[#log]
    if tail.historical then
        -- Registering while the snapshot is delivered attaches at its end and
        -- catches up like any late subscriber (principle 21).
        assert(select('#', nefor.bus.on_fold(function(row, before)
            if row.historical then
                assert(before == true and row.payload == repeated)
                mark('snapshot-observed')
            end
        end)) == 0)
    elseif tail.payload == 'fence' then
        in_lua = true
        -- The mutable Lua mirror is not the subscription source.
        log[2].payload = 'mutated'
        assert(select('#', nefor.bus.on_event('fixture.*', function(row, before)
            assert(not in_lua and not row.historical and row.payload == repeated)
            first[#first + 1] = tostring(before)
        end)) == 0)
        -- A raising handler stays registered, and later handlers still run.
        assert(select('#', nefor.bus.on_event('fixture.same', function(row)
            raised[#raised + 1] = row.payload
            if #raised == 1 then error('registration survives a raising handler') end
        end)) == 0)
        assert(nefor.engine.try_send_indexed(repeated) == 4)
        assert(select('#', nefor.bus.on_entry(function(row, before)
            assert(not in_lua and not row.historical)
            second[#second + 1] = row.payload .. ':' .. tostring(before)
            if row.payload == repeated and #second == 3 then
                in_lua = true
                assert(select('#', nefor.bus.on_event('fixture.same', function(entry, prior)
                    assert(not in_lua and not entry.historical and entry.payload == repeated)
                    nested[#nested + 1] = tostring(prior)
                    if #nested == 2 then
                        assert(table.concat(first, ',') == 'true,false')
                        assert(table.concat(second, '|') == repeated .. ':true|fence:true|' .. repeated .. ':true')
                        assert(table.concat(nested, ',') == 'true,true')
                        assert(#raised == 2, 'raising handler saw ' .. #raised .. ' rows')
                        mark('caught-up-without-append')
                    end
                end)) == 0)
                assert(#nested == 0)
                in_lua = false
            end
        end)) == 0)
        assert(#first == 0 and #second == 0)
        in_lua = false
    end
end
