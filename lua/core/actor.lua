-- examples/nefor-agent/actor.lua — Lua-side actor runtime.
--
-- ## What this is
--
-- A minimal runtime for "Lua-resident plugins" — modules that participate
-- in the broadcast bus exactly like Rust subprocess plugins do. Each
-- registered actor exposes a `receive_msg(envelope)` function that the
-- runtime calls for every wire envelope on the bus. Actors emit by
-- calling their own `send_msg(...)` (purely side-effecting, plugin-
-- internal) which typically calls `nefor.engine.send(...)` to put a wire
-- envelope on the bus.
--
-- The runtime is intentionally tiny:
--
--   * `actor.install()` — enable subscriptions and synthesize shutdown.
--   * `actor.spawn(spec)` — register an actor (a table with `name` +
--     `receive_msg`).
--   * No subscription tables, no addressing, no targeted routing. Every
--     actor sees every envelope and filters in `receive_msg`.
--
-- ## Why plugin-as-data
--
-- Each module that wants to participate as an actor returns a table with
-- the actor shape:
--
--     return {
--       name        = "sessions",
--       receive_msg = function(entry, before_attachment) ... end,
--       send_msg    = function(internal) ... end,
--       -- + whatever helpers / public methods the module exposes
--     }
--
-- `init.lua` then calls `actor.spawn(sessions)` to register
-- it. `read_imported = true` selects the provenance-aware fold subscription.
-- Such an actor must handle imported rows as state, not as live effects.
--
-- Each actor subscribes separately. The bus reads the same ordered log
-- from index zero for a new subscriber, then follows the live tail.
-- An append during delivery is read in a later pass, not re-entrantly.
--
-- ## Lifecycle

--
-- Engine shutdown arrives as a synthesized wire envelope of kind
-- `engine.shutdown`, so actors handle it via `receive_msg` like any
-- other message. No separate teardown hook.
--
-- ## Anti-patterns (will silently degrade behaviour)
--
--   * An actor calling another actor's methods directly (synchronous
--     cross-module coupling). All inter-actor communication goes via
--     the bus.
--   * An actor declaring a subscription pattern. Filter in `receive_msg`.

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
  if spec.to_plugin_readonly ~= nil and type(spec.to_plugin_readonly) ~= "boolean" then
    error("actor.spawn: spec.to_plugin_readonly must be a boolean or nil", 2)
  end

  if spec.read_imported ~= nil and type(spec.read_imported) ~= "boolean" then
    error("actor.spawn: spec.read_imported must be a boolean or nil", 2)
  end

  if spec.command then
    if spec.from_plugin or spec.to_plugin then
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

  if nefor.events and nefor.events.on then
    -- Synthesize a wire envelope for engine shutdown so actors handle
    -- it via receive_msg like any other message. Manifesto §3e lists
    -- `shutdown` as a system kind on the wire; engine.shutdown here is
    -- the in-VM analogue for Lua actors that don't have a stdin.
    nefor.events.on("shutdown", function(_payload)
      local now = nefor.engine.now()
      local ok, payload = pcall(nefor.json.encode, {
        type = "shutdown",
        from = "engine",
        ts   = now,
        body = actor_protocol.shutdown {},
      })
      if not ok then return end
      local entry = { ts = now, origin = "engine", payload = payload }
      for _, spec in ipairs(M.actors) do
        if spec.read_all_entries then
          -- This notification was not appended to the canonical log.
          if spec.handle_shutdown then spec.handle_shutdown() end
        else
          deliver(spec, entry, false)
        end
      end
    end)
  end

  M.installed = true
end

-- Build an identity-passthrough actor spec for a Rust-binary plugin
-- that speaks the canonical wire shape directly (no translation).
--
-- Generic shape — shared by every plugin whose lua-side wrapper is
-- pure passthrough (mag-plugin,
-- and any future binary that needs no domain translation):
--
--   * `from_plugin`: re-emit every envelope onto the bus via
--     `nefor.engine.send`, defaulting `from` to `name` when missing.
--   * `to_plugin`: deliver to the binary via `nefor.engine.deliver`,
--     skipping `env.replay` (stateful binaries must not see resume-
--     time replays) and skipping self-emissions (`env.from == name`,
--     so the binary doesn't see its own bus echoes).
--   * `receive_msg`: no-op (the wrapper has no Lua-side state).
--
-- Plugin-specific compositors that need translation primitives or
-- orchestrator coupling build their own spec inline — this helper is
-- the right answer ONLY when the wrapper is genuinely identity
-- passthrough.
--
-- Args:
--   name    — bus identity for the wrapper actor. Required.
--   command — argv array used to spawn the binary. Required.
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
      if not env.replay and env.from ~= name then
        -- Strip framework-only fields (`replay`, …) when encoding for
        -- the wire — the protocol parser rejects unknown fields.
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
