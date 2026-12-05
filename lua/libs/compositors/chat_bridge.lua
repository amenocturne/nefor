-- lua/libs/compositors/chat_bridge.lua — engine-side actor that bridges
-- the bus to the nefor-tui plugin binary's stdio. Validate session lifecycle
-- messages before stripping Lua-only provenance. Replay and admitted lifecycle
-- messages use protected FIFO delivery so chat/init.lua can rebuild its transcript.
--
-- The companion UI script lives at `examples/nefor-agent/chat/init.lua` and is
-- loaded by the nefor-tui binary itself; the two run in different
-- processes and share no Lua state.

local ncp = require("core.ncp")
local replay = require("libs.sessions.replay")
local session_protocol = require("nefor.session_protocol")
local ncp_protocol = require("nefor.ncp_protocol")
local tool = require("nefor.tool_protocol")
local conversation = require("nefor.conversation_protocol")
local json = nefor.json

local M = {}

function M.encode_event(env)
  return json.encode({ type = env.type, from = env.from, ts = env.ts, body = env.body })
end

local chunk_delimiters = {
  [session_protocol.replay_start.kind] = "start",
  [session_protocol.replay_end.kind] = "end",
}
local lifecycle = {
  [session_protocol.session_start.kind] = true,
  [session_protocol.session_end.kind] = true,
  [session_protocol.resume_loading.kind] = true,
  [session_protocol.replay_progress.kind] = true,
  [session_protocol.replay_start.kind] = true,
  [session_protocol.replay_end.kind] = true,
  [session_protocol.resume_ended.kind] = true,
  [session_protocol.transition_failed.kind] = true,
}

local function admits_lifecycle(env, kind)
  local delimiter = chunk_delimiters[kind]
  -- The start delimiter itself is replay-marked; shape alone is not order.
  if delimiter then return env.replay_frame == delimiter end
  if env.replay then return false end
  if kind == session_protocol.transition_failed.kind then
    local body = env.body
    if body.before_activation ~= nil or body.resume_id == nil then
      return env.original_broadcast_step and replay.acquisition_failure(env.from, body)
    end
    if body.operation ~= "resume" or type(body.message) ~= "string" or body.message == "" then return false end
  end
  return env.session_control == kind
    or (env.original_broadcast_step and replay.supplementary_control(env.from, env.body) == kind)
end

-- Input is already routed and classified by NCP. Preparation may check the
-- resulting wire, but cannot confer provenance or choose its recipients.
function M.routed_frame(env, admitted_wire, project)
  local kind = type(env.body) == "table" and env.body.kind
  if admitted_wire == false or kind == conversation.inspector_reply_pending.kind or kind == conversation.inspector_request_pending.kind
      or env.from == "nefor-tui" or (lifecycle[kind] and not admits_lifecycle(env, kind)) then return end
  if not admitted_wire then
    local outgoing = env
    if project then outgoing = project(env) end
    if not outgoing then return end
    admitted_wire = M.encode_event(outgoing)
  end
  return admitted_wire, env.replay == true or lifecycle[kind] == true, lifecycle[kind] and kind
end

-- A fresh pair of readers per candidate opening. The composition supplies
-- the same pure route predicate used by NCP, not a second routing policy.
function M.prepare_wires(route, project)
  return function()
    local readers = { step = replay.reader(), attach = replay.reader() }
    return function(payload, target, derived, check)
      local ok, env = pcall(json.decode, payload)
      if not ok or not ncp.step_event(env) then return end
      local row = { origin = "step", target = target }
      local wires = {}
      for _, origin in ipairs({ "step", "attach" }) do
        if origin == "step" or not target or target == "nefor-tui" then
          -- A derived manager append follows the entire chunk, not the
          -- recorder input that caused it. It cannot change either cursor.
          local historical, delimiter
          if not derived then historical, delimiter = readers[origin](row, env) end
          local kind = env.body.kind
          local wire
          if kind ~= ncp_protocol.delivery_failed.kind and kind ~= tool.pending_result_kind
              and route(env, "nefor-tui", origin) then
            wire = M.routed_frame({
              type = env.type, from = type(env.from) == "string" and env.from or "engine",
              ts = env.ts, body = env.body, replay = historical, replay_frame = delimiter,
              session_control = replay.bus_control(row, env),
              original_broadcast_step = replay.original_broadcast_step(row),
            }, nil, project)
            if wire then
              local description = "TUI " .. origin .. " replay frame"
              check(description, wire, "nefor-tui")
              local accepted, reason = nefor.engine.check_ncp_envelope(wire)
              if not accepted then return nil, description .. " rejected: " .. reason end
            end
          end
          wires[origin] = wire or false
        end
      end
      return wires
    end
  end
end

function M.spawn_spec(command, inspector, replay_receipts, project)
  if type(command) ~= "table" then
    error("chat_bridge.spawn_spec: command must be a table, got " .. type(command))
  end
  local name = "nefor-tui"

  local function from_plugin(envs)
    for _, env in ipairs(envs) do
      if type(env.body) == "table" and not (inspector and inspector.publish_request(env)) then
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
      local kind = type(env.body) == "table" and env.body.kind
      if kind == conversation.inspector_reply_pending.kind then
        local reply = inspector and inspector.take_reply(env)
        if reply then payloads[#payloads + 1] = reply end
      else
        local admitted
        if replay_receipts then admitted = replay_receipts.wire(env) end
        local payload, protected, control = M.routed_frame(env, admitted, project)
        if payload then
          if inspector and control then inspector.lifecycle(control, env.body) end
          payloads[#payloads + 1] = payload
          needs_protected_delivery = needs_protected_delivery or protected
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
