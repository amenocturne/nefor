local mode, root = table.unpack(nefor.runtime.argv)
local refuse = assert(nefor.engine.refuse_sync_processes)
local exec, execute, popen = nefor.engine.exec, os.execute, io.popen

local function rejected(call, reason, ...)
  local ok, err = pcall(call, ...)
  assert(not ok and tostring(err):find(reason, 1, true), tostring(err))
end

local function exercise(phase)
  local function marker(binding)
    local path = root .. '/' .. phase .. '-' .. binding
    return "printf test > '" .. path:gsub("'", "'\\''") .. "'"
  end
  rejected(exec, 'nefor.engine.exec: synchronous subprocess calls are disabled',
    { '/bin/sh', '-c', marker('exec') })
  rejected(execute, 'os.execute: synchronous subprocess calls are disabled', marker('execute'))
  rejected(popen, 'io.popen: synchronous subprocess calls are disabled', marker('popen'), 'r')
end

if mode == 'guarded' then
  refuse()
  exercise('boot')

  package.cpath = root .. '/?.so'
  local module = require('external_fixture')
  assert(module.value == 'independent native module')
  local open = assert(package.loadlib(root .. '/external_fixture.so', 'luaopen_external_fixture'))
  assert(open().value == module.value)
else
  assert(assert(exec { '/bin/sh', '-c', 'printf test' }).stdout == 'test')
  local ok, kind, code = execute('exit 0')
  assert(ok and kind == 'exit' and code == 0)
  local pipe = assert(popen('printf test', 'r'))
  assert(pipe:read('a') == 'test')
  assert(pipe:close())
  -- A config may install packages with subprocesses during boot, then opt in.
  refuse()
  exercise('compat-boot')
end

function dispatch() end
nefor.plugins.spawn {
  name = 'ready-peer',
  command = { '/bin/sh', '-c', 'printf "{}\\n"; cat >/dev/null' },
}
local started = false
function invoke_from_plugin_batch()
  if started then return end
  started = true
  exercise('live')
  rejected(refuse, 'must opt in during config boot')
  nefor.engine.shutdown { code = 0, reason = 'sync process fixture', grace_ms = 1000 }
end
