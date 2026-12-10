-- A config that crashes during init. The engine ends with the executor's
-- status and does not start it again.
local _, dir = table.unpack(nefor.runtime.argv)
local starts = assert(io.open(dir .. '/starts', 'a'))
assert(starts:write('start\n'))
assert(starts:close())
local parent = nefor.engine.exec { '/bin/sh', '-c', 'printf %s "$PPID"' }
local file = assert(io.open(dir .. '/executor-pid', 'w'))
assert(file:write(parent.stdout))
assert(file:close())
error('fixture crash')
