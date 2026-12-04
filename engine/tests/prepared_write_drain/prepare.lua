local config = assert(os.getenv('FIXTURE_CONFIG')) .. '/config/'
local prepared = dofile(config .. 'prepared_packages.lua')
local specs = dofile(config .. 'packages.lua')
assert(prepared.publish(prepared.select(nefor.fs.data_root(), specs), specs))
os.exit(0)
