-- Whether a workflow keeps to the permission of the agent that starts it, with what
-- MAG says of its own nodes and of the example config's. What the agent reads of it is
-- in lua/libs/lead-workflow/tests/approval_test.lua.
local ceiling = require("libs.mag-workspace.creator-ceiling")

local approvals = {}
for _, path in ipairs({ "/plugins/mag/src/structural-nodes.json", "/examples/nefor-agent/nodes/declarations.json" }) do
  local file = assert(io.open(_repo_root .. path))
  local declarations = nefor.json.decode(file:read("*a"))
  file:close()
  for _, declaration in ipairs(declarations) do
    approvals[declaration.identity or ("nefor.factory." .. declaration.name)] = declaration.approval
  end
end
assert(approvals["nefor.factory.run-tool"].judge.kind == "noop")
assert(approvals["nefor.factory.shell-script"].judge.kind == "capability")
assert(approvals["nefor.factory.process-exec"].judge.kind == "capability")
-- A node of some config that always needs more than reading.
approvals["nefor.factory.release"] = { noun = "release", judge = { kind = "noop" }, cancel = { kind = "noop" },
  permission = { kind = "minimum", policy = "Default", reason = "it publishes a release" } }
for _, contract in pairs(approvals) do assert(contract.cancel.kind == "noop") end

local function node(id, factory, params)
  return { id = id, factory = "nefor.factory." .. factory, params = params or {} }
end
local function problem(policy, ...) return ceiling({ nodes = { ... } }, policy, approvals) end
local function agent(id, policy)
  return node(id, "run-tool", { tool_approval_policy = { constructor = policy } })
end
local function has(text, part) assert(text and text:find(part, 1, true), tostring(text)) end

-- What a command is, is judged elsewhere.
local command = node("command", "shell-script", { script = "the command" })
assert(problem("ReadOnly", agent("reader", "ReadOnly"), command) == nil)
assert(problem("Default", agent("writer", "Default"), command, node("publish", "release")) == nil)

local found = problem("ReadOnly", node("publish", "release"), agent("writer", "Default"), command,
  agent("reader", "ReadOnly"))
assert(found)
has(found, "- node `publish`: it publishes a release (requires Default)")
has(found, "- node `writer`: the agent's approval policy is wider than its creator's (requires Default)")
assert(select(2, found:gsub("\n", "")) == 2 and not found:find("the command", 1, true))

has(problem(nil, agent("reader", "ReadOnly")), "missing or unknown creator approval policy")
has(problem("Other", agent("reader", "ReadOnly")), "missing or unknown creator approval policy")
has(problem("Default", agent("odd", "Other")), "invalid `tool_approval_policy`")
has(problem("Default", node("x", "teleport")), "did not advertise this factory's approval contract")
has(problem("Default", { id = "x", factory = "shell-script", params = {} }), "does not name a qualified factory")
