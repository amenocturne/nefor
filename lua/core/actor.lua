-- Register Lua actors and subprocess adapters so both can participate in the composition’s
-- dispatch.

local actor_protocol = require("nefor.actor_protocol")
local ncp_protocol = require("nefor.ncp_protocol")

local M = {
  actors = {},

  installed = false,
}

-- Register an actor. Two shapes:
--
--   * Pure-Lua actor — no `command` field. Lives entirely in this VM;
--     receive_msg sees every wire envelope, send_msg emits via
--     nefor.engine.send.
--
--   * Rust-binary wrapper — `command` is a table the engine spawns as
--     a subprocess (same shape as `nefor.plugins.spawn`'s `command`
--     argument). The binary participates on the bus through the
--     broker's stdin/stdout pipes; the wrapper actor's receive_msg
--     can additionally translate or react to that traffic. A wrapper
--     with a no-op receive_msg is just "spawn this binary."
--
--     Optionally `from_plugin` and `to_plugin` envelope transforms
--     translate between the plugin's native wire shape and the
--     canonical bus shape. These are the same hooks `ncp.spawn`
--     accepts (and use the same machinery): when a wrapper supplies
--     them, `actor.spawn` routes the spawn through `ncp.spawn` so
--     the protocol layer registers the transforms and applies them
--     at ingress / per-target egress. Without transforms we use
--     `nefor.plugins.spawn` directly to skip the ncp transform-table
--     bookkeeping.
--
--     A process that speaks its own lines instead of NCP supplies
--     `from_plugin_lines(lines)`, which receives its stdout lines as
--     written; the actor writes to it with `nefor.engine.deliver`.
--     `libs.json-lines-plugin` builds such a spec.
local subscribe

function M.spawn(spec)
  if type(spec) ~= "table" then
    error("actor.spawn: spec must be a table", 2)
  end
  if type(spec.name) ~= "string" or spec.name == "" then
    error("actor.spawn: spec.name must be a non-empty string", 2)
  end
  if type(spec.receive_msg) ~= "function" then
    error("actor.spawn: spec.receive_msg must be a function", 2)
  end
  if spec.from_plugin ~= nil and type(spec.from_plugin) ~= "function" then
    error("actor.spawn: spec.from_plugin must be a function or nil", 2)
  end
  if spec.to_plugin ~= nil and type(spec.to_plugin) ~= "function" then
    error("actor.spawn: spec.to_plugin must be a function or nil", 2)
  end
  if spec.from_plugin_lines ~= nil and type(spec.from_plugin_lines) ~= "function" then
    error("actor.spawn: spec.from_plugin_lines must be a function or nil", 2)
  end
  if spec.to_plugin_readonly ~= nil and type(spec.to_plugin_readonly) ~= "boolean" then
    error("actor.spawn: spec.to_plugin_readonly must be a boolean or nil", 2)
  end

  if spec.read_imported ~= nil and type(spec.read_imported) ~= "boolean" then
    error("actor.spawn: spec.read_imported must be a boolean or nil", 2)
  end

  if spec.command then
    if spec.from_plugin or spec.to_plugin or spec.from_plugin_lines then
      -- Route through ncp.spawn so plugin_transforms picks up the
      -- ingress/egress hooks. Loaded lazily to avoid a require cycle
      -- when actor.lua is loaded standalone (e.g. tests that don't
      -- exercise transforms).
      local ncp = require("core.ncp")
      ncp.spawn {
        name        = spec.name,
        command     = spec.command,
        terminal    = spec.terminal,
        from_plugin    = spec.from_plugin,
        from_plugin_lines = spec.from_plugin_lines,
        to_plugin      = spec.to_plugin,
        to_plugin_readonly = spec.to_plugin_readonly,
        fold_before_egress = spec.fold_before_egress,
      }
    else
      nefor.plugins.spawn {
        name = spec.name,
        command = spec.command,
        terminal = spec.terminal,
      }
    end
  end

  -- Only attach after native registration has accepted a command actor.
  M.actors[#M.actors + 1] = spec
  if M.installed then subscribe(spec) end
end

local function is_report_feedback(event)
  if not event then return false end
  if event.kind == actor_protocol.handler_failed.kind then return true end
  if event.kind ~= ncp_protocol.delivery_failed.kind or event.decoded.from ~= "engine" then return false end

  -- An egress failure can describe an entire batch. Only a complete batch
  -- made up of reports is known to be feedback rather than unrelated work.
  local correlations = event.body.correlations
  if type(correlations) ~= "table" or #correlations == 0
      or #correlations ~= event.body.count then return false end
  for _, item in ipairs(correlations) do
    if type(item) ~= "table" or item.kind ~= actor_protocol.handler_failed.kind then return false end
  end
  return true
end

local function diagnostic_text(text)
  -- An exception can carry arbitrarily many bytes; the report must itself fit
  -- on the wire and be valid UTF-8. Keep the original detail in the log.
  local stop = math.min(#text, 2048)
  local valid, invalid_at = utf8.len(text:sub(1, stop))
  if not valid then stop = invalid_at - 1 end
  if stop == #text then return text end
  return text:sub(1, stop) .. "… (see engine log)"
end

local function deliver(a, envelope, before_attachment, ...)
  local ok, err = pcall(a.receive_msg, envelope, before_attachment, ...)
  if not ok then
    local message = tostring(err)
    if nefor.log and nefor.log.error then
      nefor.log.error("actor: receive_msg raised", { actor = a.name, error = message })
    end
    if not is_report_feedback(require("core.event").decode(envelope)) then
      local payload = nefor.json.encode({
        type = "event", from = "engine", ts = nefor.engine.now(),
        body = actor_protocol.handler_failed { actor = diagnostic_text(a.name), message = diagnostic_text(message) },
      })
      local sent, failure = nefor.engine.try_send(payload)
      if not sent and nefor.log and nefor.log.error then
        nefor.log.error("actor: handler failure report could not be published", {
          actor = a.name, error = failure.message,
        })
      end
    end
  end
end

subscribe = function(spec)
  if spec.read_fold_index then
    nefor.bus.on_fold(function(entry, before_attachment, index)
      deliver(spec, entry, before_attachment, index)
    end, true)
  elseif spec.read_imported then
    nefor.bus.on_fold(function(entry, before_attachment) deliver(spec, entry, before_attachment) end)
  elseif spec.read_all_entries then
    nefor.bus.on_entry(function(entry, before_attachment) deliver(spec, entry, before_attachment) end)
  elseif nefor.bus and nefor.bus.on_event then
    nefor.bus.on_event("*", function(entry, before_attachment) deliver(spec, entry, before_attachment) end)
  end
end

function M.install()
  if M.installed then return end
  for _, spec in ipairs(M.actors) do subscribe(spec) end

  M.installed = true
end

-- Use this adapter when a subprocess already speaks the composition’s wire protocol.
function M.identity_spec(name, command)
  if type(name) ~= "string" or name == "" then
    error("actor.identity_spec: name must be a non-empty string", 2)
  end
  if type(command) ~= "table" then
    error("actor.identity_spec: command must be a table", 2)
  end

  local json = nefor.json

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
    for _, env in ipairs(envs) do
      if env.from ~= name then
        -- The peer wire accepts only the envelope fields, not wrapper metadata.
        nefor.engine.deliver(name, json.encode({
          type = env.type,
          from = env.from,
          ts   = env.ts,
          body = env.body,
        }))
      end
    end
  end

  return {
    name        = name,
    command     = command,
    from_plugin = from_plugin,
    to_plugin   = to_plugin,
    to_plugin_readonly = true,
    receive_msg = function(_) end,
  }
end

-- Test-only: clear all registered actors and reset draining state.
-- Production code should not call this.
function M._reset()
  M.actors = {}
  M.installed = false
end

return M
