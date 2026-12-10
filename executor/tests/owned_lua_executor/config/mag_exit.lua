local _, dir, fixture, config_dir = table.unpack(nefor.runtime.argv)
local root = config_dir .. '/../../../../'
package.path = root .. 'lua/?.lua;' .. root .. 'lua/?/init.lua;' .. root .. 'examples/nefor-agent/?.lua;' .. package.path
local function mark(name)
    assert(assert(io.open(dir .. '/' .. name, 'w')):close())
end
local ncp = require('core.ncp')
ncp.set_protocol_name("fixture-config")
local actor = require('core.actor')
local route = require('runtime.file-approval-route').new({ gate = 'gate', file_source = 'basic-tools',
    graph_host = 'mag', conversation_reader = 'conversation-manager', screen = 'nefor-tui' })
local losses = 0
local seen = {}
local finished, missing = 'mag-run-finished', 'mag-run-unsettled'

-- A MAG peer sends one run terminal and exits cleanly. Lead-workflow must fold
-- the terminal first (the run completes, no authority loss), then the exit
-- (the unsettled run becomes unknown, one loss).
function dispatch(log) route(log) end
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch
ncp.spawn({name = 'mag', command = {fixture, 'owned-mag-exit-peer'}})

local noop = function() end
local lead = assert(require('libs.lead-workflow').new({
    tool_gate = 'gate', sessions_root = '/var/empty', current_session_id = function() return 'test-session' end,
    resolve_model_snapshot = noop, decide_capability = noop,
    agentic_loop = {
        capability_lost = noop, acquire_request_obligation = noop, settle_request_obligation = noop,
        record_request_outcome = noop, relay_run_completion = noop, fail_request = noop, interrupt_request = noop,
        lead_scoped_id = noop, current_request_ids = function() return {} end,
        mag_authority_lost = function() losses = losses + 1 end,
    },
}, true))
local registry = lead._internals.run_registry
assert(lead._internals.register_active_run(finished, {}, nil, nil, 'finished', 'test-session'))
assert(lead._internals.register_active_run(missing, {}, nil, nil, 'missing', 'test-session'))
actor.install()
actor.spawn(lead)

local function verify()
    assert(#seen == 2, 'must observe exactly the peer terminal and the genuine exit: ' .. #seen)
    local a, b = seen[1], seen[2]
    assert(a.kind == 'mag.run_result' and a.from == 'mag')
    assert(b.kind == 'exit' and b.peer == 'mag' and b.exit == 'clean_exit')
    assert(a.finished == 'completed' and b.finished == 'completed')
    assert(a.finished_body.result.text == 'usable result' and b.finished_body == a.finished_body)
    assert(a.missing ~= 'unknown' and b.missing == 'unknown' and b.missing_body == nil)
    assert(a.losses == 0 and b.losses == 1 and losses == 1)
    mark('mag-exit-folded')
    fixture_finish()
end

local function snapshot(fields)
    local a, b = registry:get(finished), registry:get(missing)
    fields.finished, fields.missing, fields.losses = a.status, b.status, losses
    fields.finished_body, fields.missing_body = a.canonical_body, b.canonical_body
    seen[#seen + 1] = fields
end

nefor.bus.on_entry(function(row)
    local env = nefor.json.decode(row.payload)
    assert(env.body.kind ~= 'engine.plugin_process_terminated' or env.body.plugin ~= 'mag',
        'live process exit must not enter the bus')
    if env.body.kind == 'mag.run_result' then snapshot { kind = env.body.kind, from = env.from } end
end)

function on_process_observation(observation)
    if observation.peer ~= 'mag' then return end
    assert(observation.kind == 'exit', 'expected a genuine clean exit')
    for _, peer in ipairs(nefor.engine.plugins()) do
        assert(peer ~= 'mag', 'MAG still listed when its exit is observed')
    end
    lead.on_process_observation(observation)
    snapshot { kind = observation.kind, peer = observation.peer, exit = observation.outcome.kind }
    verify()
end
