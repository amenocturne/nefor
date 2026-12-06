local dir = nefor.fs.data_root()
assert(nefor.fs.is_dir(dir))
assert(type(nefor.version) == "string" and type(nefor.engine.version()) == "string")
assert(nefor.io.read_line() == nil)
local run, err = nefor.engine.exec { "/bin/sh", "-c", "printf sample; printf failure >&2; exit 7" }
assert(run.code == 7 and run.stdout == "sample" and run.stderr == "failure" and err ~= nil)
assert(nefor.json.decode(nefor.json.encode({ value = run.stdout })).value == "sample")
if nefor.executor then
  assert(nefor.engine.executable() == "/bin/sh")
  assert(type(nefor.engine.send) == "function" and nefor.engine.defer == nil)
  assert(nefor.bus == nil and nefor.plugins == nil and nefor.process == nil)
end
