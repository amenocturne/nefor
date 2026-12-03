local mode, dir, config_dir = table.unpack(nefor.runtime.argv)
assert(NEFOR_CONFIG_DIR == config_dir)
assert(nefor.io.read_line() == nil)
assert(io.read('*a') == '')
local saved = {ts = '2026-04-23T12:00:00.000Z', origin = 'config-input', target = 'saved-peer', payload = 'saved'}
if mode == 'seeded' or mode == 'seed-error' then
    assert(not pcall(nefor.engine.seed_log, {saved, {payload = 'bad row'}}))
    assert(select('#', nefor.engine.seed_log({saved})) == 0)
    local ok, err = pcall(nefor.engine.seed_log, {saved})
    assert(not ok and tostring(err):find('cannot seed a nonempty log', 1, true))
end
assert(not pcall(nefor.engine.try_send, 'not a boot operation'))
print('config diagnostics are not NCP')
local actions = dofile(NEFOR_CONFIG_DIR .. '/setup.lua')
for _, run in ipairs(actions) do run(dir) end
if mode == 'error' or mode == 'seed-error' then error('fixture init failed') end
if mode == 'missing' then return end
if mode == 'stall' then while true do end end

local cursor = 0
function dispatch(log)
    for i = cursor + 1, #log do
        local row = log[i]
        if row.payload == 'saved' then
            assert(i == 1 and mode == 'seeded')
            assert(row.ts == saved.ts)
            assert(row.historical and row.origin == 'config-input' and row.target == 'saved-peer')
        elseif row.payload == 'live-input' then
            assert(i == (mode == 'seeded' and 2 or 1) and not row.historical)
            local ok, err = pcall(nefor.engine.seed_log, {})
            assert(not ok and tostring(err):find('config boot is not open', 1, true))
            assert(nefor.engine.try_send_indexed('live-effect') == i + 1)
        end
    end
    cursor = #log
end
