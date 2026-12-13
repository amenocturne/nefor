-- plugins/mag/lua/mag-kernel/registry.lua — the factory constructors node
-- work runs through.
--
-- A factory is a declaration (plain data: name, params, input shapes, output
-- tags, type scheme, approval meaning) plus a constructor
-- `fn(id, params, emit, deps) -> instance`. The Rust graph runtime validates
-- the declarations and serves their contracts from the config’s --nodes file;
-- `tests/work_host_declarations.rs` checks the factories' own declarations against it.
-- This registry only finds a constructor by factory name or qualified
-- identity (`nefor.factory.<name>` unless the declaration names one).

local approval_contract = require("nefor.mag_factory_approval")

local registry = {}
registry.__index = registry

function registry.new()
  return setmetatable({ factories = {}, identities = {} }, registry)
end

-- Register a factory: a declaration plus its constructor. A name and an
-- identity are each claimed once. Returns the declaration.
function registry:register(entry)
  if type(entry) ~= "table" or type(entry.declaration) ~= "table" then
    return nil, "register expects { declaration = {...}, construct = fn }"
  end
  local decl = entry.declaration
  if type(decl.name) ~= "string" or decl.name == "" then
    return nil, "declaration.name must be a non-empty string"
  end
  if type(entry.construct) ~= "function" then
    return nil, string.format("factory %q: construct must be a function", decl.name)
  end
  if self.factories[decl.name] then
    return nil, string.format("factory %q already registered", decl.name)
  end
  local identity = decl.identity or ("nefor.factory." .. decl.name)
  if not approval_contract.qualified(identity) then
    return nil, string.format("factory %q: identity must be a qualified symbol", decl.name)
  end
  if self.identities[identity] then
    return nil, string.format("factory identity %q already registered", identity)
  end
  self.factories[decl.name] = { declaration = decl, construct = entry.construct }
  self.identities[identity] = decl.name
  return decl
end

-- Construct an instance via the named factory. `emit` is the actor's whole
-- outbound world; `deps` carries runtime capabilities, threaded through
-- untouched. Rejects an unknown factory.
function registry:construct(name, id, params, emit, deps)
  local f = self.factories[name] or self.factories[self.identities[name]]
  if not f then
    return nil, string.format("unknown factory %q", tostring(name))
  end
  return f.construct(id, params, emit, deps)
end

return registry
