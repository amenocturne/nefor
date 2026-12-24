-- Whether a workflow keeps to the permission of the agent that starts it, with what
-- MAG says of its own nodes and of the example config's. What the agent reads of it is
-- in tests/lua/lead-workflow/approval_test.lua.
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
for _, contract in pairs(approvals) do assert(contract.cancel.kind == "noop") end

local function node(name, factory, params, bound)
  return { name = name, factory = "nefor.factory." .. factory, params = params or {}, bound = bound or {} }
end
local function problem(policy, ...) return ceiling({ nodes = { ... } }, policy, approvals) end
local function agent(name, policy, bound)
  return node(name, "run-tool", { tool_approval_policy = { constructor = policy } }, bound)
end
local function has(text, part) assert(text and text:find(part, 1, true), tostring(text)) end

-- What a command is, is judged elsewhere, also when it is only known later.
local command = node("command", "shell-script", { script = "the command" }, { "script" })
assert(problem("ReadOnly", agent("reader", "ReadOnly"), command, node("open", "worktree-open")) == nil)
assert(problem("Default", agent("writer", "Default"), command, node("create", "worktree-create")) == nil)

local found = problem("ReadOnly", node("create", "worktree-create"), agent("writer", "Default"), command,
  agent("maybe wider", "ReadOnly", { "tool_approval_policy" }), agent("reader", "ReadOnly"))
has(found, "- node `create`: it creates a Git worktree and a branch (requires Default)")
has(found, "- node `writer`: the agent's approval policy is wider than its creator's (requires Default)")
has(found, "- node `maybe wider`: the agent's permission parameter `tool_approval_policy` is bound at run time")
assert(select(2, found:gsub("\n", "")) == 3 and not found:find("the command", 1, true))
has(problem("Default", agent("maybe wider", "ReadOnly", { "tool_approval_policy" })), "is bound at run time")

has(problem(nil, agent("reader", "ReadOnly")), "missing or unknown creator approval policy")
has(problem("Other", agent("reader", "ReadOnly")), "missing or unknown creator approval policy")
has(problem("Default", agent("odd", "Other")), "invalid `tool_approval_policy`")
has(problem("Default", node("x", "teleport")), "did not advertise this factory's approval contract")
has(problem("Default", { name = "x", factory = "worktree-open", params = {}, bound = {} }), "does not name a qualified factory")
