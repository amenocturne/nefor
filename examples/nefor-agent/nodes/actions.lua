-- The nodes that run a program, a shell script or a Git worktree step. The
-- workflow was approved as a whole before it started (`judge` in runtime/tools.lua), so
-- the step only has to be done: the actions actor (lua/libs/actions) is asked for it.
--
-- A node does one step at a time; other nodes and runs don't wait for it.
local action = require("nefor.action_protocol")
local contracts = require("libs.actions.contracts")
local node = require("nodes.node")

-- A program that fails still has a result. What it means is the workflow's call.
local function process_result(output)
  local ended = output.termination
  return "nefor.process.Result", {
    stdout = output.stdout, stderr = output.stderr,
    termination = ended.kind == "code" and { constructor = "ProcessExited", value = { code = ended.code } }
      or { constructor = "ProcessSignaled", value = { signal = ended.signal } },
  }
end

local function worktree(output)
  if output.ok then return "nefor.worktree.Ready", output.worktree end
  return nil, output.error.kind .. ": " .. output.error.message
end

-- By the kind of the firing. The node's params are the action's arguments; the
-- ones in `filled` must not be empty, which MAG's types can't say.
local STEPS = {
  ["graph.node.process_exec"] = { operation = "process.exec", result = process_result, filled = { "cwd" } },
  ["graph.node.shell_script"] = { operation = "shell.script", result = process_result, filled = { "cwd", "script" } },
  ["graph.node.worktree_create"] = { operation = "git_worktree_create", result = worktree,
    filled = { "repository", "path", "branch", "base" } },
  ["graph.node.worktree_open"] = { operation = "git_worktree_open", result = worktree,
    filled = { "repository", "path", "branch" } },
}

local M = { name = "mag-actions", kinds = STEPS }

local function check(step, params)
  local _, err = contracts.validate(step.operation, params)
  if err then return err end
  for _, field in ipairs(step.filled) do
    if params[field] == "" then return step.operation .. ": expected non-empty " .. field end
  end
end

-- `executor` is the name of the actions actor.
function M.new(publish, executor)
  local asked = {} -- the queue of the node that asked for an action, by the action's id
  local count = 0

  -- A node's queue is a list of firings. The first one is being done, as the
  -- action `queue.id`.
  local function start(queue)
    local firing = queue[1]
    local context = firing.context
    count = count + 1
    queue.id = context.scope .. "/" .. M.name .. ":" .. count
    asked[queue.id] = queue
    publish(action.request {
      executor = executor, id = queue.id, from = firing.node_id,
      operation = STEPS[firing.kind].operation, args = firing.params,
      -- Which run asks. The tool gate reminds it of the instruction files in the
      -- folder the step works in, for as long as the run lasts.
      invocation = {
        session_id = context.session_id, run_id = firing.run_id, run_scope = context.scope,
        actor_id = firing.node_id, model_actor_id = firing.node_id, capability_id = queue.id,
        principal = context.principal, conversation_id = context.conversation_id,
        root_conversation_id = context.conversation_id,
      },
    })
  end

  local function fail_all(queue, why)
    for i, firing in ipairs(queue) do
      queue[i] = nil
      publish(node.failed(firing, STEPS[firing.kind].operation .. " " .. why))
    end
  end

  -- Stop what the node does. A cancelled action isn't answered.
  local function cancel(queue)
    if not queue.id then return false end
    asked[queue.id] = nil
    publish(action.cancel { executor = executor, id = queue.id })
    queue.id = nil
    return true
  end

  local function finished(body)
    local queue = body.caller == M.name and asked[body.id]
    if not queue then return end
    asked[body.id], queue.id = nil, nil
    local firing = table.remove(queue, 1)
    local step = STEPS[firing.kind]
    local wire, value = nil, body.error
    if value == nil then wire, value = step.result(body.output) end
    if wire then
      publish(node.done(firing, wire, value))
      if #queue > 0 then start(queue) end
    else
      publish(node.failed(firing, step.operation .. ": " .. value))
      -- The run fails with it. Nothing more should happen in the meantime.
      fail_all(queue, "skipped after failure")
    end
  end

  local receive = node.receiver(M.kinds, {
    open = function() return {} end,
    fire = function(queue, firing)
      local problem = check(STEPS[firing.kind], firing.params)
      if problem then return publish(node.failed(firing, problem)) end
      queue[#queue + 1] = firing
      if #queue == 1 then start(queue) end
    end,
    interrupt = function(queue)
      if cancel(queue) then fail_all(queue, "interrupted") end
    end,
    retire = cancel,
  })

  return function(body)
    if body.kind == action.result.kind then return finished(body) end
    receive(body)
  end
end

return M
