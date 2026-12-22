local _, dir, fixture = table.unpack(nefor.runtime.argv)
local function mark(name)
    assert(assert(io.open(dir .. '/' .. name, 'w')):close())
end

local repeated = '{"body":{"kind":"fixture.same"}}'
assert(nefor.engine.publish({{ts = '2026-04-23T12:00:00.000Z', origin = 'saved', payload = repeated}}) == 1)
nefor.bus.set_resumed_predicate(function(position) return position == 1 end)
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

fixture_subscribe(function(tail)
    if tail.historical then
        -- Registering while the snapshot is delivered attaches at its end and
        -- catches up like any late subscriber (principle 21).
        assert(select('#', nefor.bus.on_fold(function(row, before)
            if row.historical then
                assert(before == true and row.payload == repeated)
                mark('snapshot-observed')
            end
        end)) == 0)
    elseif tail.payload == repeated then
        -- A subscriber cannot change what late subscribers read.
        tail.payload = 'mutated'
    elseif tail.payload == 'fence' then
        in_lua = true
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
                        fixture_finish()
                    end
                end)) == 0)
                assert(#nested == 0)
                in_lua = false
            end
        end)) == 0)
        assert(#first == 0 and #second == 0)
        in_lua = false
    end
end)
