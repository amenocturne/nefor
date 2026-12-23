-- Run MAG's approved effect steps (a process, a script, a Git worktree)
-- through actions. Each graph instance runs one step at a time; other nodes
-- and other runs need not wait for it.
local contracts = require("libs.actions.contracts")
local action = require("nefor.action_protocol")
local M = { name = "mag-actions" }

local function process(body, operation)
  local output = body.output
  local term = type(output) == "table" and output.termination
  local key = type(term) == "table" and term.kind
  if (key ~= "code" and key ~= "signal") or math.type(term[key]) ~= "integer"
      or type(output.stdout) ~= "string" or type(output.stderr) ~= "string" then
    return nil, operation .. ": capability returned malformed ProcessResult"
  end
  -- A nonzero exit is still a result. The workflow decides what it means.
  return { wire = "nefor.process.Result", value = {
    stdout = output.stdout, stderr = output.stderr,
    termination = {
      constructor = key == "code" and "ProcessExited" or "ProcessSignaled",
      value = { [key] = term[key] },
    },
  } }
end

local function worktree(body, operation)
  local output = body.output
  if type(output) ~= "table" then return nil, operation .. ": capability returned a non-object result" end
  if output.ok ~= true then
    local failure = type(output.error) == "table" and output.error or {}
    return nil, string.format("%s: %s: %s", operation, tostring(failure.kind or "git-failed"),
      tostring(failure.message or "git-worktree operation failed"))
  end
  if type(output.worktree) ~= "table" then return nil, operation .. ": capability omitted the worktree" end
  return { wire = "nefor.worktree.Ready", value = output.worktree }
end

-- The node's params are the action's arguments. Fields listed in `filled`
-- must not be empty strings.
local steps = {
  ["graph.node.process_exec"] = { operation = "process.exec", result = process, filled = { "cwd" } },
  ["graph.node.shell_script"] = { operation = "shell.script", result = process, filled = { "cwd", "script" } },
  ["graph.node.worktree_create"] = { operation = "git_worktree_create", result = worktree,
    filled = { "repository", "path", "branch", "base" } },
  ["graph.node.worktree_open"] = { operation = "git_worktree_open", result = worktree,
    filled = { "repository", "path", "branch" } },
}

local function validate(step, params)
  local valid, err = contracts.validate(step.operation, params)
  if not valid then return nil, err end
  -- A step's input is never its stdin.
  if params.stdin ~= nil then return nil, step.operation .. ": a graph step takes no stdin" end
  for _, field in ipairs(step.filled) do
    if params[field] == "" then return nil, step.operation .. ": expected non-empty " .. field end
  end
  return true
end

function M.new(publish, executor)
  local runs, pending, sequence = {}, {}, 0

  local function done(fire, output, err)
    publish { kind = "graph.node.done", run_id = fire.run_id, node_id = fire.node_id,
      firing_id = fire.firing_id, output = output, error = err }
  end

  -- The request carries its run's provenance, so the tool gate can remind
  -- the run of the instruction files the step touches while the run lives.
  -- A request id under the run's scope is what ties the two together.
  local function start(queue)
    local fire = queue[1]
    local context = fire.context
    sequence = sequence + 1
    queue.id = context.scope .. "/" .. M.name .. ":" .. sequence
    pending[queue.id] = queue
    publish(action.request {
      executor = executor, id = queue.id, from = fire.node_id,
      operation = steps[fire.kind].operation, args = fire.params,
      invocation = {
        session_id = context.session_id, run_id = fire.run_id, run_scope = context.scope,
        actor_id = fire.node_id, model_actor_id = fire.node_id, capability_id = queue.id,
        principal = context.principal, conversation_id = context.conversation_id,
        root_conversation_id = context.conversation_id,
      },
    })
  end

  return function(body)
    local step = steps[body.kind]
    if body.kind == action.result.kind then
      if body.caller ~= M.name then return end
      local queue = pending[body.id]
      if not queue then return end
      pending[body.id] = nil
      queue.id = nil
      local fire = table.remove(queue, 1)
      local operation = steps[fire.kind].operation
      local output, err
      if body.error ~= nil then
        err = operation .. ": " .. tostring(body.error)
      else
        output, err = steps[fire.kind].result(body, operation)
      end
      done(fire, output, err)
      -- A failed firing ends the run; don't launch another effect while
      -- the graph is processing that failure.
      if err then
        for i, waiting in ipairs(queue) do
          queue[i] = nil
          done(waiting, nil, steps[waiting.kind].operation .. " skipped after failure")
        end
      elseif #queue > 0 then
        start(queue)
      end
    elseif step then
      local nodes = runs[body.run_id] or {}
      runs[body.run_id] = nodes
      local queue = nodes[body.node_id] or { seen = {} }
      nodes[body.node_id] = queue
      -- Remember only IDs once work leaves the queue. An interrupt
      -- settles firings but does not end this node's lifetime.
      if queue.seen[body.firing_id] then return end
      queue.seen[body.firing_id] = true
      local valid, err = validate(step, body.params)
      if not valid then
        done(body, nil, err)
        return
      end
      queue[#queue + 1] = body
      if #queue == 1 then start(queue) end
    elseif body.kind == "graph.node.cancel" then
      local nodes = runs[body.run_id]
      local queue = nodes and nodes[body.node_id]
      if not queue then return end
      if body.reason == "retired" then
        nodes[body.node_id] = nil
        if not next(nodes) then runs[body.run_id] = nil end
      end
      if not queue.id then return end
      pending[queue.id] = nil
      publish(action.cancel { executor = executor, id = queue.id })
      -- Retirement revokes all slots. Interrupt leaves them open, but
      -- action.cancel detaches the waiter so there won't be an exit reply.
      if body.reason == "interrupt" then
        queue.id = nil
        for i, fire in ipairs(queue) do
          queue[i] = nil
          done(fire, nil, steps[fire.kind].operation .. " interrupted")
        end
      end
    end
  end
end

return M
