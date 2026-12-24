local mag = require("libs.mag-workspace")
local approval = require("nefor.tool_approval")
local dense = require("nefor.json_copy").dense
local contract = require("nefor.mag_factory_approval")
local M = {}

local function text(value) return type(value) == "string" and value ~= "" end

-- Validate the collections consumed by fold_nodes before walking them: ipairs
-- alone could skip an actor or a template in a malformed compiler reply.
local function inventory_problem(decoded)
  if type(decoded) ~= "table" or (decoded.kind ~= "program" and decoded.kind ~= "delta")
      or type(decoded.modification) ~= "table" or not dense(decoded.modification.actors)
      or not dense(decoded.operations) then
    return "expected a decoded program or delta with dense actor and operation lists"
  end
  if decoded.kind == "delta" and #decoded.operations ~= 0 then return "a delta cannot have operations" end
  local function actors_problem(actors, key, context)
    local seen = {}
    for index, actor in ipairs(actors) do
      local name = type(actor) == "table" and actor[key]
      if not text(name) or seen[name] then
        return context .. ".actors[" .. index .. "] lacks a unique " .. key
      end
      seen[name] = true
    end
  end
  local problem = actors_problem(decoded.modification.actors, "id", "initial")
  if problem then return problem end
  local seen = {}
  for index, op in ipairs(decoded.operations) do
    local context = "operations[" .. index .. "]"
    if type(op) ~= "table" or not text(op.id) or seen[op.id] or type(op.template) ~= "table"
        or not dense(op.template.actors) then
      return context .. " lacks a unique id or dense template actor list"
    end
    seen[op.id] = true
    problem = actors_problem(op.template.actors, "slot", context .. ".template")
    if problem then return problem end
  end
end

local function bound_parameters(actor, is_template)
  local bindings = actor.parameter_bindings
  if bindings == nil and not is_template then return {} end
  if not dense(bindings) then return nil, "parameter_bindings must be a dense list" end
  local roots = {}
  for _, binding in ipairs(bindings) do
    local path = type(binding) == "table" and binding.path
    if not dense(path) or #path == 0 then return nil, "a parameter binding lacks a path" end
    for _, part in ipairs(path) do
      if not text(part) then return nil, "a parameter binding has an invalid path" end
    end
    roots[path[1]] = true
  end
  return roots
end

local function check_node(node, creator_policy, factory_approvals)
  local actor = node.actor
  if not contract.qualified(actor.factory) then
    return "unknown_factory", "the artifact does not name a qualified factory"
  end
  local declared = factory_approvals[actor.factory]
  if declared == nil then return "unknown_factory", "the runtime did not advertise this factory's approval contract" end
  local problem = contract.problem(declared)
  if problem then return "invalid_factory_approval", problem end
  local bound, binding_problem = bound_parameters(actor, node.kind == "template")
  if not bound then return "invalid_parameter_binding", binding_problem end
  local permission = declared.permission
  if permission.kind == "minimum" and approval.wider(permission.policy, creator_policy) then
    return "creator_ceiling_exceeded", permission.reason, permission.policy
  end
  if permission.kind == "agent" then
    local name = permission.parameter
    -- Even a nested update can replace the policy constructor. The literal
    -- template value is then only a placeholder, not evidence of permission.
    if bound[name] then
      return "unresolved_permission_binding", "the agent's permission parameter `" .. name .. "` is bound at run time"
    end
    local required, err = approval.from_mag(type(actor.params) == "table" and actor.params[name])
    if not required then return "invalid_node_permission", "invalid `" .. name .. "`: " .. err end
    if approval.wider(required, creator_policy) then
      return "creator_ceiling_exceeded", "the agent's approval policy is wider than its creator's", required
    end
  end
end

-- Integration: after mag.decode_artifact, before any verdict or permission
-- mode decision, call check(creator_policy, decoded, factory_approvals) with
-- the authoritative creator policy and the factory_approvals from mag.loaded.
-- Only report.allowed == true may continue to review or dispatch. A rejected
-- report is not an approval result that an operator or mode may override.
-- Findings are in artifact order, identify initial actors and template slots,
-- and contain no command content. A pass never substitutes for evaluating a
-- factory's judge: e.g. command bytes belong to command review, while an
-- agent's delegated policy must be provable before a verdict.
function M.check(creator_policy, decoded, factory_approvals)
  local report = { allowed = false, creator_policy = approval.is_policy(creator_policy) and creator_policy or nil,
    checked = 0, findings = {} }
  local function fail(code, message)
    report.findings[1] = { code = code, message = message }
    return report
  end
  if not report.creator_policy then return fail("invalid_creator_policy", "missing or unknown creator approval policy") end
  if type(factory_approvals) ~= "table" then return fail("missing_factory_approvals", "no runtime factory approval snapshot") end
  local problem = inventory_problem(decoded)
  if problem then return fail("invalid_artifact_inventory", problem) end
  mag.fold_nodes(decoded, report, function(acc, node)
    acc.checked = acc.checked + 1
    local code, message, required = check_node(node, creator_policy, factory_approvals)
    if code then
      local actor = node.actor
      acc.findings[#acc.findings + 1] = {
        code = code, message = message, required_policy = required,
        address = node.address, kind = node.kind, factory = type(actor.factory) == "string" and actor.factory or nil,
        actor_id = node.kind == "initial" and actor.id or nil,
        operation_id = node.operation and node.operation.id,
        slot = node.kind == "template" and actor.slot or nil,
      }
    end
    return acc
  end)
  report.allowed = #report.findings == 0
  return report
end

function M.describe(report)
  if report.allowed then return nil end
  local lines = { "the workflow does not satisfy its creator's approval ceiling:" }
  for _, finding in ipairs(report.findings) do
    local name = finding.actor_id
    if finding.kind == "template" then name = finding.slot .. " (template of " .. finding.operation_id .. ")" end
    local node = name and ("node `" .. name .. "`: ") or ""
    local required = finding.required_policy and (" (requires " .. finding.required_policy .. ")") or ""
    lines[#lines + 1] = "- " .. node .. finding.message .. required
  end
  return table.concat(lines, "\n")
end

return M
