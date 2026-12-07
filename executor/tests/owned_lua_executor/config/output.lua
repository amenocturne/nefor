local argv = nefor.runtime.argv
assert(#argv == 3 and argv[1] == "" and argv[2] == "--literal=空 白" and argv[3] == "line\nnext")
assert(io.stdin:read(1) == nil)
assert(io.stdout:write('{"type":"event","body":{"kind":"engine.executor.boot_ready"}}\n lua\0\255'))
assert(io.stdout:flush())
assert(io.stderr:write('lua diagnostic\r\n'))
assert(io.stderr:flush())
assert(os.execute([[printf 'native-tail'; printf 'native diagnostic\000' >&2]]))
function dispatch() end
nefor.plugins.spawn { name = 'output-peer', command = { '/bin/sh', '-c', [[printf 'begin\n'; cat >/dev/null]] } }
function invoke_from_plugin_batch(source, lines)
  assert(source == 'output-peer' and #lines == 1 and lines[1] == 'begin')
  nefor.engine.shutdown { code = 17, reason = 'output fixture complete', grace_ms = 1000 }
end
