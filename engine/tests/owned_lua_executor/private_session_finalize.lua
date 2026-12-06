local mode, dir, lua, fixture = table.unpack(nefor.runtime.argv)
assert(nefor.engine.standalone_session_finalization == true)
package.path = lua .. '/?.lua;' .. lua .. '/?/init.lua;' .. package.path
local ncp, actor, envelope = require('core.ncp'), require('core.actor'), require('core.envelope')
local function mark(name)
  assert(assert(io.open(dir .. '/' .. name, 'w')):close())
end
if mode == 'unconfirmed' or mode == 'invalid-body' then
  local register = assert(nefor.engine.on_private_session_finalize)
  nefor.engine.on_private_session_finalize = function(bind)
    register(function(after)
      local record, finalize = bind(after)
      return record, function()
        local row, sync = finalize()
        -- The engine stores Sessions' row unchanged, so the only invalid row it
        -- can refuse is one that is not a single frame.
        if mode == 'invalid-body' then row = row .. '\n{"extra":true}' end
        return row, function(rows)
          assert(sync(rows))
          mark('sync-withheld')
          return false
        end
      end
    end)
  end
end
local sessions = assert(require('libs.sessions').new {root = dir, finalize_on_private_shutdown = true, record_action_drain = true})
actor.spawn(sessions)
local pending = mode == 'pending' or mode == 'deadline' or mode == 'receipt-stall'
local function shutdown()
  nefor.engine.shutdown {code = 0, reason = 'private Sessions fixture', grace_ms = pending and 1800 or 700}
end
local function publish(body)
  assert(envelope.checked_emit_as('fixture-caller', nil, body))
end
if pending then
  local actions = require('libs.actions.actor').new {
    name = 'actions', on_loss = function() end,
    on_drain_terminal = function(_, _, reply) return reply.output == 'written' end,
    on_drain_receipt = function()
      mark('settled')
      if mode == 'receipt-stall' then
        repeat until io.open(dir .. '/never-release', 'r')
      end
    end,
  }
  actor.spawn(actions)
  local ingress = actions.bind_peer('basic-tools')
  actor.spawn {
    name = 'basic-tools', command = {fixture, 'owned-drain-action-peer', dir,
      mode == 'deadline' and 'drain-action-deadline' or 'drain-action-claim'},
    receive_msg = function() end, to_plugin = function() end,
    from_plugin = function(envs)
      for _, env in ipairs(envs) do
        if env.body.kind == 'fixture.action_received' then shutdown()
        elseif env.body.kind == 'capability.result' or env.body.kind == 'capability.stream' then
          mark('ordinary-after-cutoff')
        else ingress {env} end
      end
    end,
  }
end
actor.spawn {
  name = 'fixture-caller',
  receive_msg = function(row, historical)
    if historical then return end
    local body = nefor.json.decode(row.payload).body
    if body.kind == 'sessions.session_start' and not pending then
      if mode ~= 'empty' then publish {kind = 'chat.input.submit'} end
      shutdown()
    elseif body.kind == 'basic-tools.hello' and pending then
      publish {kind = 'chat.input.submit'}
      publish {kind = 'action.request', executor = 'actions', id = 'write-once',
        operation = 'write_file', args = {path = dir .. '/effect', new_string = 'written'}}
    elseif body.kind == 'action.result' or body.kind == 'sessions.session_end' then
      mark('ordinary-after-cutoff')
    end
  end,
}
invoke_from_plugin_batch = ncp.invoke_from_plugin_batch
function dispatch(log) ncp.dispatch(log, function() return false end) end
actor.install()
if mode == 'never-open' then
  nefor.engine.defer(shutdown)
else
  assert(sessions.init())
end
