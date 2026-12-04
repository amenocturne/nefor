local mode, dir, fixture = table.unpack(nefor.runtime.argv)
local lua_root = NEFOR_CONFIG_DIR .. '/../../../../lua/'
package.path = lua_root .. '?.lua;' .. lua_root .. '?/init.lua;' .. package.path
local ncp, actor = require('core.ncp'), require('core.actor')
local envelope = require('core.envelope')
local registered
local function mark_claim(scope, outcome)
    assert(mode == 'drain-action-claim' or mode == 'drain-action-receipt-loss' or mode == 'drain-action-post-sync-error' or mode == 'drain-action-gap' or mode == 'drain-action-callback-error', 'invalid terminal reached the Actions waiter')
    assert(scope.actor == 'actions' and scope.caller == 'fixture-caller')
    assert(scope.action_id == 'write-once' and scope.native_id == registered)
    assert(outcome.output == 'written' and outcome.error == nil)
    -- Diagnostic witness only: this is not a canonical record or a journal row.
    local file = assert(io.open(dir .. '/terminal-claims', 'a'))
    assert(file:write(scope.native_id, '\n'))
    assert(file:close())
    if mode == 'drain-action-callback-error' then error('fixture callback failure') end
    if mode == 'drain-action-gap' then
        local release
        repeat release = io.open(dir .. '/gap-installed', 'r') until release
        release:close()
    end
    return true
end
local actions = require('libs.actions.actor').new {
    name = 'actions', on_loss = function() end,
    on_drain_receipt = function(position)
        if mode == 'drain-action-post-sync-error' then
            -- Sessions has synced; fail the consumer before acknowledging it.
            local release
            repeat release = io.open(dir .. '/peer-exit', 'r') until release
            release:close()
            error('fixture lost receipt observation after Sessions sync')
        end
        local file = assert(io.open(dir .. '/terminal-receipt', 'w'))
        assert(file:write(position, '\n'))
        assert(file:close())
    end,
    on_drain_terminal = (mode ~= 'drain-action-cutoff') and mark_claim or nil,
}
local deliver_action = assert(nefor.engine.deliver_action)
nefor.engine.deliver_action = function(peer, scope, payload)
    assert(not registered and peer == 'basic-tools')
    assert(scope.actor == 'actions' and scope.caller == 'fixture-caller' and scope.action_id == 'write-once')
    assert(nefor.json.decode(payload).body.id == scope.native_id)
    deliver_action(peer, scope, payload)
    registered = scope.native_id
end
local function shutdown()
    assert(registered, 'the real Actions actor must use registered dispatch')
    nefor.engine.shutdown {code = 0, reason = 'action drain fixture', grace_ms = 1800}
end
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch
function dispatch(log) ncp.dispatch(log, function() return false end) end

local sessions = assert(require('libs.sessions').new {root = dir, record_action_drain = true})
actor.spawn(sessions)

local ingress = actions.bind_peer('basic-tools')
actor.spawn {
    name = 'basic-tools', command = {fixture, 'owned-drain-action-peer', dir, mode},
    receive_msg = function() end,
    to_plugin = function() end,
    from_plugin = function(envs)
        for _, env in ipairs(envs) do
            if env.body.kind == 'fixture.action_received' then
                assert(mode ~= 'drain-action-live')
                shutdown()
            else
                assert(not (mode ~= 'drain-action-live' and (env.body.kind == 'capability.result'
                    or env.body.kind == 'capability.stream')), 'post-cutoff frame reached ordinary ingress')
                ingress {env}
            end
        end
    end,
}
actor.spawn(actions)
actor.spawn {
    name = 'fixture-caller',
    receive_msg = function(row, historical)
        if historical then return end
        local env = nefor.json.decode(row.payload)
        if env.from == 'basic-tools' and env.body.kind == 'basic-tools.hello' then
            assert(envelope.checked_emit_as('fixture-caller', nil, {kind = 'chat.input.submit'}))
            assert(envelope.checked_emit_as('fixture-caller', nil, {
                kind = 'action.request', executor = 'actions', id = 'write-once',
                operation = 'write_file', args = {path = dir .. '/effect', new_string = 'written'},
            }))
        elseif env.from == 'actions' and env.body.kind == 'action.result' and mode ~= 'drain-action-live' then
            local file = assert(io.open(dir .. '/ordinary-result', 'w'))
            assert(file:close())
        elseif mode == 'drain-action-live' and env.from == 'actions'
            and env.body.kind == 'action.result' and env.body.id == 'write-once' then
            assert(env.body.caller == 'fixture-caller' and env.body.output == 'written')
            shutdown()
        end
    end,
}
actor.install()
assert(sessions.init())
