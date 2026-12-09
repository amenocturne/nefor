-- An owned job with a grandchild, in its own process group. When the engine
-- pipe closes, the executor kills that group and exits without Lua.
local _, dir = table.unpack(nefor.runtime.argv)
local function write(name, text)
    local path = dir .. '/' .. name
    local file = assert(io.open(path .. '.tmp', 'w'))
    assert(file:write(text))
    assert(file:close())
    assert(os.rename(path .. '.tmp', path))
end
local parent = nefor.engine.exec { '/bin/sh', '-c', 'printf %s "$PPID"' }
write('executor-pid', parent.stdout)
nefor.process.spawn({
    cmd = '/bin/sh',
    args = {'-c', 'sleep 300 & echo $$; wait'},
    on_stdout = function(group) write('job-group', group) end,
    on_exit = function() write('job-exit-callback', '') end,
})
function dispatch() end
