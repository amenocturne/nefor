-- Typed in-VM actors over the existing core.actor runtime. Composition still
-- installs that runtime and decides where each actor starts.
local runtime = require("core.actor")
local event = require("core.event")
local message_type = require("nefor.message_type")

local M = {}

-- An actor definition is reusable. receive is keyed by protocol values, not
-- wire kind strings. any(state, body, kind, entry) runs after the typed
-- handler, or alone for an unmatched kind. kind is the wire string: there is
-- no global registry with which to resolve an unmatched kind to a type value.
local function invalid_definition(message)
  return nil, { code = "actor_definition_invalid", message = message }
end

-- Returns a definition or nil and a startup error value.
function M.define(spec)
  if type(spec) ~= "table" or type(spec.receive) ~= "table" then
    return invalid_definition("actor.define: receive must be a table")
  end
  local receive = {}
  local kinds = {}
  for message, handler in pairs(spec.receive) do
    if type(message) ~= "table" or type(message.kind) ~= "string" or message.kind == "" then
      return invalid_definition("actor.define: receive keys must be message types")
    end
    if type(handler) ~= "function" then
      return invalid_definition("actor.define: receive values must be handlers")
    end
    if kinds[message.kind] then
      return invalid_definition("actor.define: duplicate message kind " .. message.kind)
    end
    kinds[message.kind] = true
    receive[message] = handler
  end
  if type(spec.name) ~= "string" or spec.name == "" then
    return invalid_definition("actor.define: name must be a non-empty string")
  end
  if type(spec.init) ~= "function" then
    return invalid_definition("actor.define: init must be a function")
  end
  if spec.any ~= nil and type(spec.any) ~= "function" then
    return invalid_definition("actor.define: any must be a function or nil")
  end
  return { name = spec.name, init = spec.init, select_handler = message_type.receiver(receive), any = spec.any }
end

-- Each entry is { definition, options }. init(options) runs before that
-- actor registers; it should not emit messages it expects the actor to see.
-- Returns nil on success or the first init error. Earlier registrations
-- remain; a composition should stop startup on error. Handlers report expected
-- failures through messages for the affected work.
function M.start(actors)
  for _, item in ipairs(actors) do
    local definition, options = item[1], item[2]
    local state, err = definition.init(options)
    if err ~= nil then return err end
    if state == nil then
      return { code = "actor_init_failed", message = definition.name .. " init returned no state" }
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
  end
end

return M
