local id = assert(os.getenv('FIXTURE_REOPEN_ID'))
local lua_root = assert(os.getenv('FIXTURE_RUNTIME')) .. '/lua/'
package.path = lua_root .. '?.lua;' .. lua_root .. '?/init.lua;' .. package.path
local ncp, actor = require('core.ncp'), require('core.actor')
local protocol = require('nefor.session_protocol')
local sessions = assert(require('libs.sessions').new {root = nefor.fs.data_root() .. '/sessions'})
actor.spawn(sessions)
actor.install()
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch
function dispatch(log) ncp.dispatch(log, function() return false end) end

local input = assert(io.open('expected', 'rb'))
local expected = input:read('*a')
input:close()
local count, opening = 0, nil
nefor.bus.on_fold(function(row)
  if row.historical then
    if row.payload == expected then count = count + 1 end
    return
  end
  local ok, env = pcall(nefor.json.decode, row.payload)
  if not ok or env.from ~= 'sessions' or env.body.session_id ~= id then return end
  if env.body.kind == protocol.session_start.kind and env.body.from_import then
    opening = env.body.resume_id
  elseif env.body.kind == protocol.resume_ended.kind and opening and env.body.resume_id == opening then
    assert(count == 1, 'expected exactly one historical MAG diagnostic')
    local output = assert(io.open('reopened', 'w'))
    assert(output:write(id)); assert(output:close())
    nefor.engine.shutdown {code = 0, reason = 'strict journal import observed', grace_ms = 1800}
  end
end)
assert(sessions.init_import(id, nil, nil, require('libs.conversation-manager.runtime').validate_import) == id)
