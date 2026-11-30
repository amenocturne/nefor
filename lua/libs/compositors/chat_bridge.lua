-- lua/libs/compositors/chat_bridge.lua — engine-side actor that bridges
-- the bus to the nefor-tui plugin binary's stdio. Identity passthrough
-- on both directions: the binary's outbound envelopes go on the bus
-- verbatim; inbound envelopes are re-encoded without the framework-only
-- `replay` flag (the protocol parser at the binary rejects unknown
-- fields) but with replay envelopes and resume controls protected from
-- drop-oldest delivery so chat/init.lua can rebuild its transcript.
--
-- The companion UI script lives at `examples/nefor-agent/chat/init.lua` and is
-- loaded by the nefor-tui binary itself; the two run in different
-- processes and share no Lua state.

local session_protocol = require("nefor.session_protocol")
local json = nefor.json

local M = {}

function M.spawn_spec(command)
  if type(command) ~= "table" then
    error("chat_bridge.spawn_spec: command must be a table, got " .. type(command))
  end
  local name = "nefor-tui"

  local function from_plugin(envs)
    for _, env in ipairs(envs) do
      if type(env.body) == "table" then
        nefor.engine.send(json.encode({
          type = "event",
          from = env.from or name,
          ts   = nefor.engine.now(),
          body = env.body,
        }))
      end
    end
  end

  local function to_plugin(envs)
    local payloads = {}
    local needs_protected_delivery = false
    for _, env in ipairs(envs) do
      if env.from ~= name then
        payloads[#payloads + 1] = json.encode({
          type = env.type,
          from = env.from,
          ts   = env.ts,
          body = env.body,
        })
        local body = env.body
        if env.replay == true or (type(body) == "table"
            and type(body.resume_id) == "string" and body.resume_id ~= ""
            and (body.kind == session_protocol.session_start.kind
              or body.kind == session_protocol.resume_ended.kind
              or body.kind == session_protocol.transition_failed.kind)) then
          needs_protected_delivery = true
        end
      end
    end

    if needs_protected_delivery then
      -- Keep the whole callback ordered. The live opening and completion
      -- can arrive in separate callbacks from the replay they delimit.
      nefor.engine.deliver_batch(name, payloads)
      return
    end

    for _, payload in ipairs(payloads) do
      nefor.engine.deliver(name, payload)
    end
  end

  return {
    name        = name,
    command     = command,
    terminal    = "foreground",
    from_plugin = from_plugin,
    to_plugin   = to_plugin,
    to_plugin_readonly = true,
    receive_msg = function(_) end,
  }
end

return M
