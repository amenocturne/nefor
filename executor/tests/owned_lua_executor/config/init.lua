local mode, dir, fixture, config_dir = table.unpack(nefor.runtime.argv)
assert(NEFOR_CONFIG_DIR == config_dir)
assert(nefor.io == nil)
assert(io.read('*a') == '')
local function mark(name)
    local f = assert(io.open(dir .. '/' .. name, 'w'))
    assert(f:close())
end
if mode == 'tail-eof' then
    local ok, err = pcall(nefor.bus.on_fold, function() mark('unexpected-handler') end, true)
    assert(not ok and tostring(err):find('log-tail attachment outcome unknown', 1, true), tostring(err))
    mark('tail-unknown')
    function dispatch() error('dispatch before ready') end
    return
end
if mode == 'seed-frames' then
    -- More than one executor line holds: the seed spans frames.
    local rows = {}
    for i = 1, 7 do
        rows[i] = {ts = '2026-04-23T12:00:00.000Z', origin = 'step', payload = i .. string.rep('x', 15 * 1024 * 1024)}
    end
    assert(select('#', nefor.engine.seed_log(rows)) == 0)
    function dispatch(log)
        if #log >= 7 and log[7].historical then mark('seed-frames') end
    end
    return
end
local saved = {ts = '2026-04-23T12:00:00.000Z', origin = 'config-input', target = 'saved-peer', payload = 'saved'}
local function peer(name, marker)
    return {name = name, command = {fixture, 'owned-config-peer', dir, marker}}
end
local function refused(spec, message)
    local ok, err = pcall(nefor.plugins.spawn, spec)
    assert(not ok and tostring(err):find(message, 1, true), tostring(err))
end
assert(select('#', nefor.plugins.spawn(peer('config-input', 'launched'))) == 0)
refused(peer('config-input', 'duplicate'), 'already registered')
refused(peer('caller-peer', 'duplicate'), 'already registered')
refused(peer('config-lua', 'duplicate'), 'owned executor identity')
refused(peer('engine', 'duplicate'), 'reserved')
refused({name = 'empty', command = {''}}, 'non-empty strings')
refused({name = 'cli', cli = function() end}, "'command' is required")
local foreground = peer('foreground', 'forbidden')
foreground.terminal = 'foreground'
refused(foreground, 'only detached command peers')
local fence = mode == 'attachment'
if fence then saved.payload = '{"body":{"kind":"fixture.saved"}}' end
if mode == 'seeded' or mode == 'seed-error' or fence then
    assert(not pcall(nefor.engine.seed_log, {saved, {payload = 'bad row'}}))
    assert(select('#', nefor.engine.seed_log({saved})) == 0)
    local ok, err = pcall(nefor.engine.seed_log, {saved})
    assert(not ok and tostring(err):find('cannot seed a nonempty log', 1, true))
end
local observations = {}
local function observe(text) observations[#observations + 1] = text end
local function wait_for(name)
    repeat
        local f = io.open(dir .. '/' .. name, 'r')
        if f then f:close(); return end
    until false -- bounded by the broker boot deadline
end
if fence then
    mark('seeded')
    wait_for('published-before')
    assert(select('#', nefor.bus.on_fold(function(row, before, position)
        observe(('fold:%d:%s:%s'):format(position, tostring(before), tostring(row.historical == true)))
    end, true)) == 0)
    nefor.bus.on_event('fixture.*', function(row, before)
        observe('event:' .. nefor.json.decode(row.payload).body.kind .. ':' .. tostring(before))
    end)
    mark('attached')
    wait_for('published-after')
end
assert(select('#', nefor.plugins.spawn(peer('config-second', 'second-launched'))) == 0)
if fence then
    nefor.bus.on_entry(function(row, before)
        observe('entry:' .. row.payload .. ':' .. tostring(before))
        if row.payload == 'live-effect' then
            local out = assert(io.open(dir .. '/attachment-order', 'w'))
            assert(out:write(table.concat(observations, '\n'), '\n'))
            assert(out:close())
        end
    end)
    assert(#observations == 0) -- init never runs a subscriber turn
end
for _, marker in ipairs({'launched', 'second-launched', 'caller-launched'}) do
    assert(io.open(dir .. '/' .. marker, 'r') == nil)
end
if mode == 'fresh' or mode == 'error' then
    local position = assert(nefor.engine.try_send_indexed('boot-effect', 'fixture-target'))
    assert(position == 1)
    assert(not pcall(nefor.engine.seed_log, {saved}))
end
print('config diagnostics are not NCP')
local actions = dofile(NEFOR_CONFIG_DIR .. '/setup.lua')
for _, run in ipairs(actions) do run(dir) end
if mode == 'error' or mode == 'seed-error' then error('fixture init failed') end
if mode == 'register-refused' then nefor.plugins.spawn(peer('caller-peer', 'duplicate')) end
if mode == 'missing' then return end
if mode == 'stall' then while true do end end

local cursor = 0
function dispatch(log)
    for i = cursor + 1, #log do
        local row = log[i]
        if row.payload == saved.payload then
            assert(i == 1 and (mode == 'seeded' or fence))
            assert(row.ts == saved.ts)
            assert(row.historical and row.origin == 'config-input' and row.target == 'saved-peer')
        elseif row.payload == 'boot-effect' then
            assert(mode == 'fresh' and i == 1 and not row.historical)
            assert(row.origin == 'step' and row.target == 'fixture-target')
        elseif row.payload == 'live-input' then
            assert(i == (fence and 4 or ((mode == 'seeded' or mode == 'fresh') and 2 or 1)) and not row.historical)
            if fence then
                observe('dispatch:live-input')
            end
            local ok, err = pcall(nefor.engine.seed_log, {})
            assert(not ok and tostring(err):find('config boot is not open', 1, true))
            refused(peer('too-late', 'forbidden'), 'config boot is not open')
            assert(nefor.engine.try_send_indexed('live-effect') == i + 1)
        elseif fence and row.payload == 'live-effect' then
            observe('dispatch:live-effect')
        end
    end
    cursor = #log
end

function invoke_from_plugin(source, line)
    assert(source == 'config-input')
    nefor.engine.send(line)
end
