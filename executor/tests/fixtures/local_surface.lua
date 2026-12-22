local dir = nefor.fs.data_root()
assert(nefor.fs.is_dir(dir))
assert(type(nefor.version) == "string" and type(nefor.engine.version()) == "string")
assert(nefor.io == nil)
local run, err = nefor.engine.exec { "/bin/sh", "-c", "printf sample; printf failure >&2; exit 7" }
assert(run.code == 7 and run.stdout == "sample" and run.stderr == "failure" and err ~= nil)
assert(nefor.json.decode(nefor.json.encode({ value = run.stdout })).value == "sample")
assert(nefor.fs.is_dir(NEFOR_CONFIG_DIR))
assert(type(nefor.fs.mkdir_p) == 'function' and type(nefor.fs.read) == 'function')
assert(type(nefor.process.spawn) == 'function' and type(nefor.plugins.spawn) == 'function')
assert(type(nefor.events) == 'table' and type(nefor.log.info) == 'function')
assert(not pcall(nefor.engine.exit, 'soon'))

local ts = '2026-04-23T00:00:00.000Z'
local phase = 'init'
function dispatch(log)
    local row = log[1]
    assert(#log == 1 and row.ts == ts and row.target == 'peer')
    assert(row.payload == 'start' and row.origin == 'step' and phase == 'init')
    phase = 'dispatch'
    nefor.engine.defer(function()
        assert(phase == 'fold')
        nefor.engine.exit(17)
    end)
    error('dispatch failure must not prevent subscription or deferred work')
end
nefor.bus.on_fold(function(row)
    assert(row.payload == 'start' and phase == 'dispatch')
    phase = 'fold'
end)
assert(nefor.engine.publish({{ts = ts, origin = 'step', target = 'peer', payload = 'start'}}) == 1)
