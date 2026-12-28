-- The nodes that run a program or a shell script. The workflow was approved as a whole
-- before it started (`judge` in runtime/tools.lua), so the step only has to be done: the
-- actions actor (lua/libs/actions) is asked for it.
--
-- A node does one step at a time; other nodes and runs don't wait for it.
local action = require("nefor.action_protocol")
local node = require("nodes.node")

-- A program that fails still has a result. What it means is the workflow's call.
local function termination(ended)
  if ended.kind == "code" then return { constructor = "ProcessExited", value = { code = ended.code } } end
  if ended.kind == "signal" then return { constructor = "ProcessSignaled", value = { signal = ended.signal } } end
  if ended.kind == "timeout" then
    return { constructor = "ProcessTimedOut", value = { milliseconds = ended.milliseconds } }
  end
  error("unknown process termination: " .. tostring(ended.kind))
end

local function process_result(output)
  return {
    stdout = output.stdout, stderr = output.stderr,
    termination = termination(output.termination),
  }
end

-- By the kind of the firing. The node's params are the action's arguments, and the program
-- says what is wrong with them.
local OPERATIONS = {
  ["graph.node.process_exec"] = "process.exec",
  ["graph.node.shell_script"] = "shell.script",
}

local M = { name = "mag-actions", kinds = OPERATIONS }

-- `executor` is the name of the actions actor.
function M.new(publish, executor)
  local nodes = node.new(publish)
  local count = 0

  -- A node's queue is a list of firings. The first one is being done, as the
  -- action `queue.id`.
  local function start(queue)
    local firing = queue[1]
    local context = firing.context
    count = count + 1
    queue.id = context.scope .. "/" .. M.name .. ":" .. count
    publish(action.request {
      executor = executor, id = queue.id, from = firing.node_id,
      operation = OPERATIONS[firing.kind], args = firing.params,
      -- Which run asks. The tool gate reminds it of the instruction files in the
      -- folder the step works in, for as long as the run lasts.
      invocation = {
        session_id = context.session_id, run_id = firing.run_id, run_scope = context.scope,
        actor_id = firing.node_id, capability_id = queue.id,
        principal = context.principal, conversation_id = context.conversation_id,
      },
    })
  end

  local function fail_all(queue, why)
    for i, firing in ipairs(queue) do
      queue[i] = nil
      nodes.fail(firing, OPERATIONS[firing.kind] .. " " .. why)
    end
  end

  -- Stop what the node does. A cancelled action isn't answered.
  local function cancel(queue)
    if not queue.id then return false end
    publish(action.cancel { executor = executor, id = queue.id })
    queue.id = nil
    return true
  end

  local function finished(queue, body)
    if body.caller ~= M.name or body.id ~= queue.id then return end
    queue.id = nil
    local firing = table.remove(queue, 1)
    if body.error == nil then
      nodes.done(firing, "nefor.process.Result", process_result(body.output))
      if #queue > 0 then start(queue) end
    else
      nodes.fail(firing, OPERATIONS[firing.kind] .. ": " .. body.error)
      -- The run fails with it. Nothing more should happen in the meantime.
      fail_all(queue, "skipped after failure")
    end
  end

  return nodes.receiver(M.kinds, {
    open = function() return {} end,
    fire = function(queue, firing)
      queue[#queue + 1] = firing
      if #queue == 1 then start(queue) end
    end,
    interrupt = function(queue)
      if cancel(queue) then fail_all(queue, "interrupted") end
    end,
    retire = cancel,
    hear = finished,
    heard = { [action.result.kind] = true },
  })
end

return M
