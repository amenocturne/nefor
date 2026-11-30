-- Typed in-VM actors over the existing core.actor runtime. Composition still
-- installs that runtime and decides where each actor starts.
local runtime = require("core.actor")
local event = require("core.event")
local message_type = require("nefor.message_type")
local error_value = require("nefor.error")

local M = {}

-- An actor definition is reusable. receive is keyed by protocol values, not
-- wire kind strings. any(state, body, kind, entry) runs after the typed
-- handler, or alone for an unmatched kind. kind is the wire string: there is
-- no global registry with which to resolve an unmatched kind to a type value.
function M.define(spec)
  local receive = {}
  local kinds = {}
  for message, handler in pairs(spec.receive) do
    assert(type(message) == "table" and type(message.kind) == "string" and message.kind ~= "",
      "actor.define: receive keys must be message types")
    assert(type(handler) == "function", "actor.define: receive values must be handlers")
    assert(not kinds[message.kind], "actor.define: duplicate message kind " .. message.kind)
    kinds[message.kind] = true
    receive[message] = handler
  end
  assert(type(spec.name) == "string" and spec.name ~= "", "actor.define: name must be a non-empty string")
  assert(type(spec.init) == "function", "actor.define: init must be a function")
  assert(spec.any == nil or type(spec.any) == "function", "actor.define: any must be a function or nil")
  return { name = spec.name, init = spec.init, select_handler = message_type.receiver(receive), any = spec.any }
end

-- init(options) returns private instance state or nil, error. It runs before
-- registration; it should not emit messages it expects the instance to see.
-- start returns true or nil, error. Handler exceptions belong to core.actor.
function M.start(definition, options)
  local state, err = definition.init(options)
  if state == nil then
    return nil, error_value.normalize(err, "actor_init_failed", definition.name .. " init returned no state")
  end
  local select_handler, any = definition.select_handler, definition.any
  runtime.spawn {
    name = definition.name,
    receive_msg = function(entry)
      local evt = event.decode(entry)
      if not evt then return end
      local handler = select_handler(evt.kind)
      if handler then handler(state, evt.body, entry) end
      if any then any(state, evt.body, evt.kind, entry) end
    end,
  }
  return true
end

return M
