-- One tool, as tool.define makes it. lua/libs/tool/init.lua explains its fields.

local approval = require("nefor.tool_approval")
local json_data = require("nefor.json_copy")
local schema = require("nefor.json_schema")
local settings = require("core.settings")
local tool_display = require("nefor.tool_display")

local M = {}

local function named(name)
  return setmetatable({}, { __tostring = function() return name end })
end
M.nothing = named("tool.nothing")
M.deferred = named("tool.deferred")

local TYPES = {
  name = "string", execute = "function", validate = "function?", cancel = "function?",
  context = "table?", execution = "table?", workflow_only = "boolean?",
}
local CHECKED_APART = { description = true, parameters = true, display = true, permission = true, approval = true,
  prepare = true }

-- What `decide` of one policy says, as a function, or nil and what is wrong.
local function decision_function(decide)
  if decide == nil then return nil, ".decide is not defined" end
  if type(decide) == "function" then return decide end
  local result, reason = decide, nil
  if type(decide) == "table" then result, reason = decide[1], decide[2] end
  local problem = approval.check_decision(result, reason)
  if problem then return nil, ".decide: " .. problem end
  return function() return result, reason end
end

local function describe_problem(text)
  if text == nil then return ".describe is not defined; give text, or tool.nothing when there is nothing to add" end
  if text ~= M.nothing and (type(text) ~= "string" or text == "") then
    return ".describe must be a non-empty string or tool.nothing"
  end
end

-- The decision functions and the texts by policy, or nil and what is wrong.
local function read_approval(entries)
  if type(entries) ~= "table" then
    return nil, "approval is not defined; it needs one entry for each approval policy ("
      .. table.concat(approval.POLICIES, ", ") .. ")"
  end
  for policy in pairs(entries) do
    if not approval.is_policy(policy) then
      return nil, "approval names unknown approval policy `" .. tostring(policy) .. "`"
    end
  end
  local decisions, texts = {}, {}
  for _, policy in ipairs(approval.POLICIES) do
    local entry, place = entries[policy], "approval." .. policy
    if type(entry) ~= "table" then return nil, "approval does not define the " .. policy .. " policy" end
    for field in pairs(entry) do
      if field ~= "decide" and field ~= "describe" then
        return nil, place .. " has unknown field `" .. tostring(field) .. "`"
      end
    end
    local problem
    decisions[policy], problem = decision_function(entry.decide)
    problem = problem or describe_problem(entry.describe)
    if problem then return nil, place .. problem end
    if entry.describe ~= M.nothing then texts[policy] = entry.describe end
  end
  return { decisions = decisions, texts = next(texts) and texts or nil }
end

local function field_problem(spec)
  local problem = settings.problem(spec, TYPES)
  if problem then return problem end
  for field in pairs(spec) do
    if not TYPES[field] and not CHECKED_APART[field] then return "unknown field `" .. tostring(field) .. "`" end
  end
  if type(spec.description) ~= "string" and type(spec.description) ~= "function" then
    return "description must be a string or a function(request) returning one"
  end
  if not approval.is_policy(spec.permission) then
    return "permission must declare one of " .. table.concat(approval.POLICIES, ", ")
  end
  if spec.prepare == nil then
    return "prepare is not defined; give a function, or tool.nothing for a tool without a prepare step"
  end
  if spec.prepare ~= M.nothing and type(spec.prepare) ~= "function" then
    return "prepare must be a function or tool.nothing"
  end
  local ok, wrong = schema.check(spec.parameters)
  if not ok then return wrong end
  ok, wrong = tool_display.validate(spec.display)
  if not ok then return "invalid display: " .. wrong end
end

-- Lua can't tell `{}` from `[]`, and an empty `required` is a list.
local function mark_schema_lists(node)
  for _, key in ipairs { "required", "enum", "oneOf" } do
    if node[key] then nefor.json.mark_array(node[key]) end
  end
  for _, child in pairs(node.properties or {}) do mark_schema_lists(child) end
  for _, child in ipairs(node.oneOf or {}) do mark_schema_lists(child) end
  if node.items then mark_schema_lists(node.items) end
end

function M.define(spec)
  local approvals
  local problem = field_problem(spec)
  if not problem then approvals, problem = read_approval(spec.approval) end
  if problem then error(("tool.define: `%s`: %s"):format(tostring(spec.name), problem), 2) end

  local name, validate = spec.name, spec.validate
  local parameters = json_data.copy(spec.parameters)
  mark_schema_lists(parameters)

  local definition = {
    name = name, description = spec.description, permission = spec.permission,
    prepare = spec.prepare, execute = spec.execute, cancel = spec.cancel,
    workflow_only = spec.workflow_only or nil,
  }

  -- What a call means for a caller with `policy`: `safe`, `unsure` or `denied` and why,
  -- or tool.deferred. Nil and the problem when that can't be said.
  function definition.decide(policy, args, call)
    local decide = approvals.decisions[policy]
    if not decide then
      return nil, "no approval policy `" .. tostring(policy) .. "`; the caller must state one of "
        .. table.concat(approval.POLICIES, ", ")
    end
    local result, reason = approval.ask("approval." .. policy .. ".decide", decide, args, call)
    if result == M.deferred and call then return result end
    if result == nil and reason then return nil, reason end
    local invalid = approval.check_decision(result, reason)
    if invalid then return nil, "its " .. policy .. " decision is invalid: " .. invalid end
    return result, reason
  end

  -- What a model is told of the tool. `request` is for a description that depends on it.
  function definition.spec(request)
    local description = spec.description
    if type(description) == "function" then description = description(request) end
    return json_data.copy {
      name = name, description = description, parameters = parameters, display = spec.display,
      context = spec.context, execution = spec.execution, workflow_only = definition.workflow_only,
      policy_descriptions = approvals.texts,
    }
  end

  -- What is wrong with the arguments of a call, for its caller, or nil.
  function definition.check(args)
    local wrong
    if validate and type(args) == "table" and not json_data.is_array(args) then
      local ran, found = pcall(validate, args)
      wrong = found
      if not ran then wrong = "`validate` failed: " .. tostring(found) end
    end
    wrong = wrong or schema.validate(parameters, args)
    if wrong then return name .. ": " .. wrong end
  end

  return definition
end

return M
