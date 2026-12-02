local Registry = require("registry")
local node_approval = require("node-approval")
local ceiling = require("libs.mag-workspace.creator-ceiling")
local mag = require("libs.mag-workspace")

local registry = Registry.new()
local function register(factory)
  return registry:register(factory)
end
for _, factory in ipairs({ require("factories.run-tool"), require("factories.worktree-create"),
    require("factories.worktree-open"), require("factories.process").script, require("factories.process").exec,
    (require("factories.stub")) }) do
  assert(register(factory))
end

local approvals = registry:approvals()
assert(approvals["run-tool"] == nil)
assert(approvals["nefor.factory.run-tool"].judge.kind == "noop")
assert(approvals["nefor.factory.shell-script"].judge.kind == "capability")
assert(approvals["nefor.factory.stub"].permission.kind == "noop")
for _, contract in pairs(approvals) do assert(contract.cancel.kind == "noop") end
registry:approvals()["nefor.factory.run-tool"].permission.parameter = "spoofed"
assert(registry:approvals()["nefor.factory.run-tool"].permission.parameter == "tool_approval_policy")

for _, field in ipairs({ "permission", "judge", "cancel" }) do
  local decl = { name = "missing-" .. field, inputs = {}, outputs = {}, approval = node_approval.inert("test") }
  decl.approval[field] = nil
  assert(not register({ declaration = decl, construct = function() end }))
end

local function actor(name, factory, params, bindings)
  local spec = {
    factory = "nefor.factory." .. factory,
    params = { ["$mag"] = "packed-value", value = params or {} },
    parameter_bindings = bindings,
  }
  if bindings then spec.slot = name else spec.id = name end
  return spec
end

local function program(initial, templates)
  return assert(mag.decode_artifact({ format = "nefor.mag", version = 4, kind = "program", program = {
    initial = { types = {}, actors = initial, routes = {}, messages = {}, nodes = {}, kills = {},
      result = { from = { type = {}, type_id = "test", leaves = {}, through = {} } } },
    operations = {
      { id = "fan-out", on = {}, captures = {}, expressions = {}, template = { actors = templates } },
    },
  } }))
end

local read, default = { tool_approval_policy = { constructor = "ReadOnly" } },
  { tool_approval_policy = { constructor = "Default" } }
local command = actor("command", "shell-script", { script = "payload never enters the report" },
  { { path = { "script" }, value = "runtime-script" } })
local report = ceiling.check("ReadOnly", program({ actor("reader", "run-tool", read) }, { command }), approvals)
assert(report.allowed and report.checked == 2 and ceiling.describe(report) == nil)

local authored = program({ actor("create", "worktree-create") }, {
  actor("writer", "run-tool", default, {}), command,
  actor("possibly-wider", "run-tool", read, { { path = { "tool_approval_policy", "constructor" }, value = "runtime-policy" } }),
  actor("reader", "run-tool", read, {}),
})
report = ceiling.check("ReadOnly", authored, approvals)
assert(not report.allowed and report.checked == 5 and #report.findings == 3)
assert(report.findings[1].address == mag.initial_actor_address("create"))
assert(report.findings[1].required_policy == "Default")
assert(report.findings[2].address == mag.template_actor_address("fan-out", "writer"))
assert(report.findings[2].code == "creator_ceiling_exceeded")
assert(report.findings[3].code == "unresolved_permission_binding")
assert(ceiling.describe(report):find("possibly-wider (template of fan-out)", 1, true))
assert(not ceiling.describe(report):find("payload", 1, true))
report = ceiling.check("Default", authored, approvals)
assert(not report.allowed and #report.findings == 1 and report.findings[1].code == "unresolved_permission_binding")
assert(ceiling.check("Default", program({ actor("writer", "run-tool", default) }, { command }), approvals).allowed)

local delta = assert(mag.decode_artifact({ format = "nefor.mag", version = 4, kind = "delta",
  delta = { types = {}, actors = { actor("open", "worktree-open") }, routes = {}, messages = {}, nodes = {}, kills = {} },
}))
assert(ceiling.check("ReadOnly", delta, approvals).allowed)
assert(ceiling.check(nil, delta, approvals).findings[1].code == "invalid_creator_policy")
assert(ceiling.check("Default", delta, {}).findings[1].code == "unknown_factory")
delta.modification.actors[1].factory = "worktree-open"
assert(ceiling.check("Default", delta, approvals).findings[1].code == "unknown_factory")
authored.operations[2] = nil
authored.operations[3] = authored.operations[1]
assert(ceiling.check("Default", authored, approvals).findings[1].code == "invalid_artifact_inventory")
