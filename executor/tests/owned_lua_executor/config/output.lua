local argv = nefor.runtime.argv
assert(#argv == 3 and argv[1] == "" and argv[2] == "--literal=空 白" and argv[3] == "line\nnext")
assert(io.stdin:read(1) == nil)
assert(io.stdout:write('{"type":"event","body":{"kind":"engine.executor.boot_ready"}}\n lua\0\255'))
assert(io.stdout:flush())
assert(io.stderr:write('lua diagnostic\r\n'))
assert(io.stderr:flush())
assert(os.execute([[printf 'native-tail'; printf 'native diagnostic\000' >&2]]))
nefor.log.error("executor-trace-marker")

local function on_stdout(line)
  assert(line == 'begin')
  nefor.engine.exit(17)
end

assert(nefor.spawn {
    command = { '/bin/sh', '-c', [[printf 'begin\n'; cat >/dev/null]] },
    on_stdout = on_stdout,
})
