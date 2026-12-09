-- Init blocks in a synchronous native call until the gate opens. Closing the
-- engine pipe must still end the executor.
local _, dir = table.unpack(nefor.runtime.argv)
local parent = nefor.engine.exec { '/bin/sh', '-c', 'printf %s "$PPID"' }
local file = assert(io.open(dir .. '/executor-pid', 'w'))
assert(file:write(parent.stdout))
assert(file:close())
nefor.engine.exec { '/bin/sh', '-c', [[: > "$1/entered"; read -r answer < "$1/gate"]], 'sh', dir }
function dispatch() end
