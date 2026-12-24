-- Which tools an agent has, and what it is told of them.

local approval = require("nefor.tool_approval")
local json_data = require("nefor.json_copy")

local M = {}

-- The definitions of tools for one request of an agent with `policy`. A provider knows
-- those of all registered tools, and one in the request comes before that. So the request
-- needs its own (`tool_specs`), and those that say something about this policy: with the
-- text added to the description. `names` are the agent's tools, and `registered` has the
-- definitions as the gate announces them.
function M.request_tool_specs(names, registered, tool_specs, policy)
  if not approval.is_policy(policy) then
    return nil, "tool.request_tool_specs: the request names no approval policy (got `" .. tostring(policy) .. "`)"
  end
  local specs, defined = {}, {}
  for i, spec in ipairs(tool_specs or {}) do
    specs[i], defined[spec.name] = spec, true
  end
  for _, name in ipairs(names or {}) do
    local spec = registered[name]
    local text = spec and spec.policy_descriptions and spec.policy_descriptions[policy]
    if text and not defined[name] then
      defined[name] = true
      specs[#specs + 1] = json_data.copy {
        name = name, owner = spec.owner, description = spec.description .. "\n\n" .. text,
        parameters = spec.parameters, execution = spec.execution,
      }
    end
  end
  return specs
end

local function set_problem(set, registered)
  local label = "toolset `" .. set.name .. "`"
  if not approval.is_policy(set.policy) then return label .. " needs a declared policy" end
  local seen = {}
  for _, name in ipairs(set.tools) do
    if seen[name] then return label .. " repeats tool `" .. name .. "`" end
    seen[name] = true
    local tool = registered[name]
    if not tool then return label .. " names unregistered tool `" .. name .. "`" end
    if tool.definition.workflow_only then return label .. " names workflow-only tool `" .. name .. "`" end
    if approval.wider(tool.definition.permission, set.policy) then
      return ("%s (%s) cannot include tool `%s` from `%s`: requires %s"):format(
        label, set.policy, name, tool.source, tool.definition.permission)
    end
  end
end

-- Checks the toolsets of a config, { name, policy, tools }, before it starts: each tool
-- comes from one of `sources`, and needs no wider policy than its set has.
-- `workflow_tool` is the tool that starts workflows, { name, file }, and the file that
-- says so; without a name there is none.
--
-- Returns the tools that the sets need, `required_tools`, and the same by source,
-- `tool_sources`, to say later which source didn't start.
function M.validate_toolsets(sets, sources, workflow_tool)
  local function invalid(message) return nil, { code = "invalid_toolset", message = message } end
  local registered = {}
  for _, source in ipairs(sources) do
    for _, definition in ipairs(source.tools) do
      local name, other = definition.name, registered[definition.name]
      if other then
        return invalid(("tool `%s` is declared by both `%s` and `%s`"):format(name, other.source, source.name))
      end
      registered[name] = { definition = definition, source = source.name }
    end
  end
  if workflow_tool and type(workflow_tool.name) == "string" and not registered[workflow_tool.name] then
    return invalid(("%s: `starts_workflows` names unregistered tool `%s`"):format(workflow_tool.file, workflow_tool.name))
  end

  local names, by_source, needed = {}, {}, {}
  for _, set in ipairs(sets) do
    local problem = set_problem(set, registered)
    if problem then return invalid(problem) end
    for _, name in ipairs(set.tools) do
      if not needed[name] then
        needed[name] = true
        names[#names + 1] = name
        local source = registered[name].source
        by_source[source] = by_source[source] or {}
        table.insert(by_source[source], name)
      end
    end
  end
  return { required_tools = names, tool_sources = by_source }
end

-- Asks the tools of `sources` what a call means: `decide(name, policy, args)` returns what
-- the tool's own decision does, or nil and why nobody can say.
function M.decision(sources)
  return function(name, policy, args)
    for _, source in ipairs(sources) do
      local definition = source.get(name)
      if definition then return definition.decide(policy, args) end
    end
    return nil, "no tool `" .. tostring(name) .. "` defines what this capability means"
  end
end

return M
