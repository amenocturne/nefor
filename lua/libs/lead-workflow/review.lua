-- Whether a compiled workflow may start, asked once, before it does.
--
-- Two questions, in this order. Does a node need a wider permission than the
-- agent that starts the workflow has? Then nothing can allow it. Otherwise
-- each node is judged by its own rule under that agent's approval policy, and
-- the results are combined: one denied node denies the workflow, else one
-- unsure node makes it unsure. What the permission mode does with the result
-- is the tool gate's business.
--
-- The rules are not here. MAG says for each kind of node what it needs and what
-- it means, and the config says what running a command or making a worktree
-- means. A node without a rule is an error, never safe, unsure or denied.
local approval = require("nefor.tool_approval")
local creator_ceiling = require("libs.mag-workspace.creator-ceiling")
local mag = require("libs.mag-workspace")
local shell = require("nefor.shell")
local utf8_prefix = require("nefor.utf8_prefix")

local M = {}

local MAX_DETAIL = 200

local function node_name(node)
  if node.kind == "template" then
    return node.actor.slot .. " (template of " .. node.operation.id .. ")"
  end
  return node.actor.id
end

-- A parameter as the person reads it: an argument vector as the command it is.
local function shown(value)
  if type(value) == "table" then value = shell.quote_argv(value) or "(malformed argument vector)" end
  local text, clipped = utf8_prefix.take(tostring(value), MAX_DETAIL)
  return "`" .. text .. (clipped and "…" or "") .. "`"
end

-- A parameter filled in while the workflow runs can't be read now. The node's
-- factory says what that means; for a command's text, that it is unsure.
local function judge_bound_parameters(actor, meanings)
  local result, reason
  for _, binding in ipairs(actor.parameter_bindings or {}) do
    local meaning = meanings[binding.path[1]]
    if meaning == nil then
      error("its factory does not say what binding `" .. binding.path[1] .. "` at run time means", 0)
    end
    if meaning ~= "ignored" and (result == nil or approval.combine(result, meaning[1]) ~= result) then
      result, reason = meaning[1], meaning[2]
    end
  end
  return result, reason
end

local function judge_node(node, policy, rule, decide_capability)
  if rule.kind == "noop" then return approval.safe end
  local params = node.actor.params
  local result, reason = judge_bound_parameters(node.actor, rule.runtime_bound)
  if result == nil then
    local args = {}
    for _, name in ipairs(rule.arguments) do args[name] = params[name] end
    result, reason = decide_capability(rule.tool, policy, args)
  end
  return result, reason, shown(params[rule.shown])
end

-- Returns `safe`, `unsure` or `denied` with every node that isn't safe and why,
-- or nil and what could not be judged.
local function judge_workflow(policy, decoded, approvals, decide_capability)
  local permitted = creator_ceiling.check(policy, decoded, approvals)
  if not permitted.allowed then return nil, creator_ceiling.describe(permitted) end

  local combined, listed, failed = approval.safe, {}, {}
  for _, node in ipairs(mag.actor_inventory(decoded)) do
    local declared = approvals[node.actor.factory]
    local name = "- node `" .. node_name(node) .. "`"
    local ok, result, reason, detail = pcall(judge_node, node, policy, declared.judge, decide_capability)
    local problem
    if not ok then problem = tostring(result)
    elseif result == nil and type(reason) == "string" and reason ~= "" then problem = reason
    else
      problem = approval.check_decision(result, reason)
      if problem then problem = "its decision is invalid: " .. problem end
    end
    if problem then
      failed[#failed + 1] = name .. ": " .. problem
    elseif result ~= approval.safe then
      combined = approval.combine(combined, result)
      listed[#listed + 1] = name .. " (" .. declared.noun .. ") " .. detail .. ": " .. reason
    end
  end
  if #failed > 0 then return nil, "the workflow could not be assessed:\n" .. table.concat(failed, "\n") end
  if combined == approval.safe then return approval.safe end
  return combined, "the workflow declares " .. #listed .. (#listed == 1 and " node" or " nodes")
    .. " not shown to be allowed under the " .. policy .. " approval policy:\n" .. table.concat(listed, "\n")
end

-- Judges a workflow and calls `done(result, reason)`, maybe later: a command is
-- judged by another program. The rule that needs it yields `start(answer) ->
-- stop` and goes on with what `answer` is called with. Returns a function that
-- stops the program and forgets the question.
--
-- `policy` is the starting agent's approval policy, `decoded` the compiled
-- workflow, `approvals` MAG's rules by kind of node, and
-- `decide_capability(capability, policy, args)` the config's.
function M.judge(policy, decoded, approvals, decide_capability, done)
  local stopped, stop = false, nil
  local judging = coroutine.create(function()
    return judge_workflow(policy, decoded, approvals, decide_capability)
  end)
  local function go_on(...)
    if stopped then return end
    stop = nil
    local ok, result, reason = coroutine.resume(judging, ...)
    if not ok then return done(nil, tostring(result)) end
    if coroutine.status(judging) == "dead" then return done(result, reason) end
    local started, running = pcall(result, go_on)
    if not started then return go_on("unavailable", tostring(running)) end
    stop = running or stop
  end
  go_on()
  return function()
    stopped = true
    if stop then stop() end
  end
end

return M
