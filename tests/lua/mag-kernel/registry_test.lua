-- tests/lua/mag-kernel/registry_test.lua — the work host's factory registry
-- (plugins/mag/lua/mag-kernel/registry.lua): constructors by name or
-- qualified identity, each claimed once.

local Registry = require("registry")
local approval = require("node-approval").inert("test node")

local registry = Registry.new()
local function factory(name, identity)
  return {
    declaration = { name = name, identity = identity, approval = approval },
    construct = function(id, params) return { id = id, params = params } end,
  }
end

assert(registry:register(factory("echo")))
local by_name = assert(registry:construct("echo", "a", { n = 1 }, function() end))
assert(by_name.id == "a" and by_name.params.n == 1)
assert(registry:construct("nefor.factory.echo", "b", {}, function() end).id == "b",
  "the default identity finds the factory")

local unknown, unknown_error = registry:construct("missing", "x", {}, function() end)
assert(unknown == nil and unknown_error:match("unknown factory"), "an unknown factory rejects")
local duplicate, duplicate_error = registry:register(factory("echo"))
assert(duplicate == nil and duplicate_error:match("already registered"), "a name is claimed once")
local same_identity, identity_error = registry:register(factory("other", "nefor.factory.echo"))
assert(same_identity == nil and identity_error:match("identity .* already registered"),
  "an identity is claimed once")
local unqualified, unqualified_error = registry:register(factory("bare", "bare"))
assert(unqualified == nil and unqualified_error:match("qualified symbol"))
assert(registry:register({ declaration = { name = "inert", approval = approval } }) == nil,
  "a factory needs a constructor")
