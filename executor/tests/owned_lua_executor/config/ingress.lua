local _, dir, fixture = table.unpack(nefor.runtime.argv)
-- A saved row from this peer comes first; positions after it are live.
local saved = {ts = '2026-04-23T12:00:00.000Z', origin = 'step',
    payload = nefor.json.encode({type = 'event', from = 'ingress-peer', body = {kind = 'fixture.input', seq = 0}})}
assert(nefor.engine.check_log_entry(saved) == true)
local refused, problem = nefor.engine.publish({saved, {origin = 'step'}})
assert(refused == nil and problem.code == 'invalid_log_entry' and #problem.message > 0)
assert(nefor.engine.publish({saved}) == 1)
nefor.bus.set_resumed_predicate(function(position) return position == 1 end)

local next_seq, historic, in_callback = 1, false, false
-- Every batch reaches Lua in stdin order and none is empty; seq 3, written
-- alone after `finish`, arrives as a one-element batch.
fixture_subscribe(function(row)
    if row.historical then historic = true end
    assert(not in_callback, 'owner reentered Lua during synchronous admission')
end)

nefor.plugins.spawn({name = 'ingress-peer', command = {fixture, 'owned-ingress-peer'}})
function invoke_from_plugin_batch(source, lines)
    assert(source == 'ingress-peer')
    assert(historic and not in_callback)
    assert(#lines > 0, "empty batch reached Lua")
    local bodies = {}
    for i, line in ipairs(lines) do bodies[i] = nefor.json.decode(line) end
    assert(bodies[1].seq ~= 3 or #bodies == 1, "the lone line arrived batched with others")
    in_callback = true
    for _, body in ipairs(bodies) do
        assert(body.kind == 'fixture.input')
        assert(body.seq == next_seq)
        if next_seq < 3 then
            assert(nefor.engine.try_send_indexed('effect-' .. next_seq) == next_seq + 1)
        end
        next_seq = next_seq + 1
    end
    if next_seq == 3 then
        nefor.engine.defer(function()
            assert(not in_callback, 'defer ran inline')
            assert(nefor.engine.try_send_indexed('deferred') == 4)
            local ok, err = nefor.engine.deliver('ingress-peer', 'finish')
            assert(ok, err and err.message)
        end)
    elseif next_seq == 4 then
        local ok, err = nefor.engine.deliver('ingress-peer', 'done')
        assert(ok, err and err.message)
    end
    in_callback = false
end

function on_process_observation(observation)
    assert(next_seq == 4 and not in_callback)
    assert(observation.kind == 'exit' and observation.peer == 'ingress-peer')
    assert(observation.outcome.kind == 'exit_code' and observation.outcome.code == 19)
    assert(assert(io.open(dir .. '/peer-exited', 'w')):close())
    fixture_finish()
end
