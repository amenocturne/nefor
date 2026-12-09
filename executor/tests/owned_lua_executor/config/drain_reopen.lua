local _, dir, fixture = table.unpack(nefor.runtime.argv)
local lua_root = NEFOR_CONFIG_DIR .. '/../../../../lua/'
package.path = lua_root .. '?.lua;' .. lua_root .. '?/init.lua;' .. package.path
local ncp, actor = require('core.ncp'), require('core.actor')
ncp.set_protocol_name("fixture-config")
local protocol = require('nefor.session_protocol')
local sessions = require('libs.sessions').new {root = dir .. '/journal', record_action_drain = true}
local actions = require('libs.actions.actor').new {name = 'actions', on_loss = function() end}
local ingress = actions.bind_peer('basic-tools')
actor.spawn(sessions)
actor.spawn(actions)
actor.spawn {
    name = 'basic-tools', command = {fixture, 'owned-drain-action-peer', dir, 'drain-action-reopen'},
    receive_msg = function() end,
    to_plugin = function() end,
    from_plugin = ingress,
}
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch
function dispatch(log) ncp.dispatch(log, function() return false end) end

local selection = assert(io.open(dir .. '/selection', 'r'))
local id = assert(selection:read('*a'))
selection:close()
local function evidence(name, value)
    local file = assert(io.open(dir .. '/' .. name, 'w'))
    assert(file:write(nefor.json.encode(value)))
    assert(file:close())
end
local opening, ready, done
local requests, results = {}, {}
actor.install()
-- on_entry deliberately excludes the seeded prefix. Its callback's second
-- argument is attachment position, not provenance; read row.historical.
nefor.bus.on_fold(function(row)
    local env = nefor.json.decode(row.payload)
    local body = env.body
    if body.kind == 'action.request' or body.kind == 'action.result' then
        local entries = body.kind == 'action.request' and requests or results
        entries[#entries + 1] = {payload = row.payload, historical = row.historical}
    elseif not row.historical and env.from == 'sessions' and body.session_id == id then
        if body.kind == protocol.session_start.kind and body.from_import then
            opening = body.resume_id
        elseif body.kind == protocol.resume_ended.kind and opening and body.resume_id == opening then
            done = body.replayed
        end
    elseif not row.historical and env.from == 'basic-tools' and body.kind == 'basic-tools.hello' then
        ready = true
    end
    if ready and done then
        evidence('reopened', {requests = requests, results = #results > 0 and results or nil, replayed = done})
        nefor.engine.shutdown {code = 0, reason = 'reopen observed', grace_ms = 1800}
        done = nil
    end
end)
local opened, saved_count = sessions.init_import(id, nil, nil, require('libs.conversation-manager.runtime').validate_import)
assert(opened == id)
nefor.bus.set_resumed_predicate(function(position) return position <= saved_count end)
