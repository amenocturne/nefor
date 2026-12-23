local _, dir, fixture, config_dir = table.unpack(nefor.runtime.argv)
local root = config_dir .. '/../../../../'
package.path = root .. 'lua/?.lua;' .. root .. 'lua/?/init.lua;' .. root .. 'examples/nefor-agent/?.lua;' .. package.path
local function mark(name)
    assert(assert(io.open(dir .. '/' .. name, 'w')):close())
end
local actor = require('core.actor')
local protocol = require("nefor.agentic_loop_protocol")
local losses = 0
local seen = {}
local finished, missing = 'mag-run-finished', 'mag-run-unsettled'

-- A MAG peer sends one run terminal and exits cleanly. Lead-workflow must fold
-- the terminal first (the run completes, no authority loss), then the exit
-- (the unsettled run becomes unknown, one loss).
invoke_from_plugin_batch = actor.invoke_from_plugin_batch
actor.spawn({name = 'mag', command = {fixture, 'owned-mag-exit-peer'}, receive_msg = function() end,
    from_plugin_lines = function(lines)
        for _, line in ipairs(lines) do require('core.envelope').emit_as('mag', nil, nefor.json.decode(line)) end
    end})

local noop = function() end
local relayed = {}
local lead = assert(require('libs.lead-workflow').new({
    tool_gate = 'gate', sessions_root = '/var/empty', current_session_id = function() return 'test-session' end,
    resolve_model_snapshot = noop, decide_capability = noop,
}))
local registry = lead._internals.registry
for _, run_id in ipairs { finished, missing } do
    registry:add({ run_id = run_id, run_name = run_id, caller = { principal = 'lead' }, request_ids = {},
        logical_nodes = {}, stop_calls = {},
        call = { settled = function() return true end, ok = noop, err = noop } }, {})
end
actor.install()
actor.spawn(lead)

local function verify()
    assert(#seen == 3, 'must observe exactly the peer terminal and the genuine exit and its loss report: ' .. #seen)
    local a, b = seen[1], seen[2]
    assert(a.kind == 'mag.run_result' and a.from == 'mag')
    assert(b.kind == 'exit' and b.peer == 'mag' and b.exit == 'clean_exit')
    assert(a.finished == 'completed' and b.finished == 'completed')
    assert(#relayed == 1 and relayed[1].run_id == finished and relayed[1].output == 'usable result')
    assert(a.missing ~= 'unknown' and seen[3].missing == 'unknown')
    assert(a.losses == 0 and b.losses == 0 and losses == 1)
    mark('mag-exit-folded')
    fixture_finish()
end

local function snapshot(fields)
    local a, b = registry:get(finished), registry:get(missing)
    fields.finished, fields.missing, fields.losses = a.status, b.status, losses
    seen[#seen + 1] = fields
end

nefor.bus.on_entry(function(row)
    local env = nefor.json.decode(row.payload)
    assert(env.body.kind ~= 'engine.plugin_process_terminated' or env.body.plugin ~= 'mag',
        'live process exit must not enter the bus')
    if env.body.kind == protocol.workflow_ended.kind and env.body.for_lead then
        relayed[#relayed + 1] = env.body
    elseif env.body.kind == protocol.mag_lost.kind then
        losses = losses + 1
        snapshot { kind = 'loss' }
        verify()
    end
    if env.body.kind == 'mag.run_result' then snapshot { kind = env.body.kind, from = env.from } end
end)

function on_process_observation(observation)
    if observation.peer ~= 'mag' then return end
    assert(observation.kind == 'exit', 'expected a genuine clean exit')
    for _, peer in ipairs(nefor.engine.plugins()) do
        assert(peer ~= 'mag', 'MAG still listed when its exit is observed')
    end
    snapshot { kind = observation.kind, peer = observation.peer, exit = observation.outcome.kind }
    require('core.envelope').emit_as('example-agent', nil, protocol.mag_lost { message = 'MAG exited' })
end
