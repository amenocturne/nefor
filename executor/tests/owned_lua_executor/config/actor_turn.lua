local _, dir, fixture, config_dir = table.unpack(nefor.runtime.argv)
local lua_root = config_dir .. '/../../../../lua/'
package.path = lua_root .. '?.lua;' .. lua_root .. '?/init.lua;' .. package.path
local ncp, actor = require('core.ncp'), require('core.actor')
ncp.set_protocol_name("fixture-config")
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch

local active
local function enter(phase)
    assert(not active, 'reentered ' .. tostring(active) .. ' from ' .. phase)
    active = phase
end
local function emit(kind, token, position)
    assert(nefor.engine.try_send_indexed(nefor.json.encode {
        type = 'event', from = 'turn-actor', body = { kind = kind, token = token },
    }) == position)
end
function dispatch(log)
    enter('dispatch')
    ncp.dispatch(log, function() return false end)
    active = nil
end

actor.spawn {
    name = 'turn-peer',
    command = {fixture, 'owned-turn-peer'},
    receive_msg = function() end,
    from_plugin = function(envs)
        enter('ingress')
        assert(#envs == 1 and envs[1].from == 'turn-peer')
        assert(envs[1].body.kind == 'fixture.start')
        emit('fixture.admitted', envs[1].body.token, 1)
        active = nil
    end,
}
actor.spawn {
    name = 'turn-actor',
    receive_msg = function(entry, before_attachment)
        local env = nefor.json.decode(entry.payload)
        local kind = env.body.kind
        if kind ~= 'fixture.admitted' and kind ~= 'fixture.finished' then return end
        enter('actor')
        assert(not before_attachment and env.from == 'turn-actor')
        local token = env.body.token
        if kind == 'fixture.finished' then
            nefor.engine.deliver('turn-peer', token)
        else
            nefor.engine.defer(function()
                enter('defer')
                emit('fixture.deferred', token, 2)
                local child
                child = nefor.process.spawn {
                    cmd = '/bin/sh', cwd = dir, stdin_piped = true,
                    args = {'-c', [[
                        printf '%s\n' "$1"
                        : > wrote-stdout
                        read -r reply || exit 1
                        printf '%s\n' "$reply" >&2
                        exit 7
                    ]], 'native-turn', token},
                    on_stdout = function(line, ...)
                        enter('stdout')
                        assert(line == token and select('#', ...) == 0)
                        emit('fixture.stdout', token, 3)
                        assert(child:write_stdin(token .. '-stderr\n'))
                        active = nil
                    end,
                    on_stderr = function(line, ...)
                        enter('stderr')
                        assert(line == token .. '-stderr' and select('#', ...) == 0)
                        emit('fixture.stderr', token, 4)
                        active = nil
                    end,
                    on_exit = function(code, ...)
                        enter('exit')
                        assert(code == 7 and select('#', ...) == 0)
                        assert(not child:write_stdin('after exit'))
                        emit('fixture.finished', token, 5)
                        active = nil
                    end,
                }
                -- Hold the callback through real child stdout, with a bounded wait.
                local waited = assert(nefor.engine.exec {'/bin/sh', '-c', [[
                    cd "$1" || exit 1
                    for i in $(seq 1 200); do
                        test -f wrote-stdout && exit 0
                        sleep 0.01
                    done
                    exit 1
                ]], 'wait-stdout', dir})
                assert(waited.code == 0 and active == 'defer')
                active = nil
            end)
        end
        active = nil
    end,
}
actor.install()

function on_process_observation(observation)
    enter('peer-exit')
    assert(observation.kind == 'exit' and observation.peer == 'turn-peer')
    assert(observation.outcome.kind == 'exit_code' and observation.outcome.code == 19)
    assert(assert(io.open(dir .. '/peer-exited', 'w')):close())
    active = nil
    fixture_finish()
end
