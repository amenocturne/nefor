-- The engine dying closes stdin for both the executor and the job.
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
assert(nefor.spawn {
    command = {'/bin/sh', '-c', 'echo $$; cat >/dev/null'},
    on_stdout = function(group) write('job-group', group) end,
    on_exit = function() write('job-exit-callback', '') end,
})
