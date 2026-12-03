local mode, dir, fixture = table.unpack(nefor.runtime.argv)
local shutdown = nefor.engine.shutdown
local function mark(name)
    assert(assert(io.open(dir .. '/' .. name, 'w')):close())
end
local function fails(request, needle)
    local ok, err = pcall(shutdown, request)
    assert(not ok and tostring(err):find(needle, 1, true), tostring(err))
end
local request = {code = 37, reason = 'fixture requested close', grace_ms = 1800}
fails({code = 2147483648, reason = 'x', grace_ms = 1}, 'does not fit in i32')
fails({code = 1, reason = '', grace_ms = 1}, 'must not be empty')
fails({code = 1, reason = 'x', grace_ms = -1}, 'non-negative integer')
fails(request, 'shutdown not submitted: ordered log is not live')

if mode == 'shutdown-real' or mode == 'shutdown-native-eof' then
    nefor.process.spawn({
        cmd = fixture,
        args = {'owned-native-term-child', dir},
        on_stdout = function(pid)
            local path = dir .. '/native-pid'
            local file = assert(io.open(path .. '.tmp', 'w'))
            assert(file:write(assert(tonumber(pid))))
            assert(file:close())
            assert(os.rename(path .. '.tmp', path))
        end,
        on_exit = function()
            assert(assert(io.open(dir .. '/native-exit-callback', 'w')):close())
        end,
    })
end

if mode == 'shutdown-real' then
    nefor.plugins.spawn({name = 'shutdown-peer', command = {fixture, 'owned-shutdown-peer', dir}})
    local folded = false
    nefor.events.on('shutdown', function()
        assert(folded, 'shutdown hook overtook the confirmed append')
        local ok, position = pcall(nefor.engine.try_send_indexed, 'fixture.after_cutoff')
        assert(not ok or position == nil, 'post-cutoff append was admitted')
        mark('shutdown-hook')
    end)
    function dispatch(log)
        local last = log[#log]
        if last and last.payload == 'fixture.before_shutdown' then
            assert(not folded)
            folded = true
        end
    end
    function invoke_from_plugin_batch(source, lines)
        if lines[1] == 'post-cutoff' then mark('unexpected-ingress') end
        assert(source == 'shutdown-peer' and #lines == 1 and lines[1] == 'request-close')
        assert(nefor.engine.try_send_indexed('fixture.before_shutdown') == 1)
        assert(select('#', shutdown(request)) == 0)
        nefor.engine.defer(function() mark('unexpected-deferred') end)
        mark('accepted')
    end
    return
end

function dispatch(log)
    local last = log[#log]
    if (mode == 'shutdown-eof' or mode == 'shutdown-timeout') and last and last.payload == 'request-close' then
        local reason = mode == 'shutdown-eof' and 'disconnected' or 'deadline'
        fails(request, 'shutdown admission unknown: ' .. reason)
        mark('unknown')
    end
end
