-- Every kind of callback the executor invokes raises once. One reader raises
-- on each report too. The reports go to `reports.json` once no more arrive.
local _, dir = table.unpack(nefor.runtime.argv)
local expected = 10
local reports, finishing = {}, false

nefor.bus.on_event('actor.handler_failed', function(row)
    local env = nefor.json.decode(row.payload)
    assert(row.origin == 'step' and row.target == nil and env.type == 'event' and env.from == 'lua-executor')
    reports[#reports + 1] = env.body.message
    if #reports < expected or finishing then return end
    finishing = true
    nefor.process.after(100, function()
        local file = assert(io.open(dir .. '/reports.json', 'w'))
        file:write(nefor.json.encode(reports))
        file:close()
        nefor.engine.exit(0)
    end)
end)
nefor.bus.on_event('actor.handler_failed', function() error('report reader') end)

nefor.bus.set_resumed_predicate(function(position)
    if position == 2 then error('predicate', 0) end
    return false
end)
nefor.bus.on_event('fixture.start', function() error('event\255', 0) end)
nefor.bus.on_entry(function(row)
    if row.payload:find('fixture.start', 1, true) then error('entry', 0) end
end)
for _, kind in ipairs { 'fixture.start', 'fixture.unreadable' } do
    nefor.engine.send(nefor.json.encode { type = 'event', from = 'fixture', body = { kind = kind } })
end

nefor.engine.defer(function() error('defer', 0) end)
nefor.process.after(1, function() error('timer', 0) end)
nefor.process.spawn {
    cmd = '/bin/sh', args = { '-c', 'echo out; echo err >&2' },
    on_stdout = function() error('stdout', 0) end,
    on_stderr = function() error('stderr', 0) end,
    on_exit = function() error('exit', 0) end,
}
nefor.plugins.spawn { name = 'peer', command = { '/bin/sh', '-c', 'echo line' } }
function invoke_from_plugin_batch() error('plugin output', 0) end
function on_process_observation(observation)
    if observation.kind == 'exit' then error('observation', 0) end
end
