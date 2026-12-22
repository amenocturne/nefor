-- Register Lua actors and subprocess adapters so both can participate in the composition’s
-- dispatch.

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
--   * Process owner — `command` is a table the engine spawns as a
--     subprocess (same shape as `nefor.plugins.spawn`'s `command`
--     argument). The process speaks its own lines: `from_plugin_lines(lines)`
--     receives its stdout lines as written, and the actor writes to it with
--     `nefor.engine.deliver`. The actor decides what reaches the bus.
--     `libs.json-lines-plugin` builds such a spec.
local subscribe

-- The line handler of each process an actor spawned, by process name.
local line_handlers = {}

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
  if spec.from_plugin_lines ~= nil and type(spec.from_plugin_lines) ~= "function" then
    error("actor.spawn: spec.from_plugin_lines must be a function or nil", 2)
  end
  if spec.command and spec.from_plugin_lines == nil then
    -- Nothing else reads a spawned process's output.
    error("actor.spawn: spec.command needs spec.from_plugin_lines to read the process's output", 2)
  end

  if spec.read_imported ~= nil and type(spec.read_imported) ~= "boolean" then
    error("actor.spawn: spec.read_imported must be a boolean or nil", 2)
  end

  if spec.command then
    nefor.plugins.spawn {
      name = spec.name,
      command = spec.command,
      terminal = spec.terminal,
    }
    line_handlers[spec.name] = spec.from_plugin_lines
  end

  -- Only attach after native registration has accepted a command actor.
  M.actors[#M.actors + 1] = spec
  if M.installed then subscribe(spec) end
end

subscribe = function(spec)
  if spec.read_fold_index then
    nefor.bus.on_fold(spec.receive_msg, true)
  elseif spec.read_imported then
    nefor.bus.on_fold(spec.receive_msg)
  elseif spec.read_all_entries then
    nefor.bus.on_entry(spec.receive_msg)
  elseif nefor.bus and nefor.bus.on_event then
    nefor.bus.on_event("*", spec.receive_msg)
  end
end

function M.install()
  if M.installed then return end
  for _, spec in ipairs(M.actors) do subscribe(spec) end

  M.installed = true
end

-- The executor's `invoke_from_plugin_batch` hook: hand a process's stdout
-- lines, as written, to the actor that spawned it.
function M.invoke_from_plugin_batch(source, lines)
  local handler = line_handlers[source]
  if not handler then
    nefor.log.warn("actor: output from a process no actor spawned dropped", { plugin = source, lines = #lines })
    return
  end
  return handler(lines)
end

-- Test-only: clear all registered actors and reset draining state.
-- Production code should not call this.
function M._reset()
  M.actors = {}
  M.installed = false
  line_handlers = {}
end

return M
