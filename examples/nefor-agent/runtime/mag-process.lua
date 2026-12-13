-- Run an approved process step through actions. Each graph instance runs
-- one command at a time; other nodes and other runs need not wait for it.
local contracts = require("libs.actions.contracts")
local action = require("nefor.action_protocol")
local M = { name = "mag-process" }

local function result(body)
  if body.error ~= nil then
    return nil, "process.exec: " .. tostring(body.error)
  end
  local output = body.output
  local term = type(output) == "table" and output.termination
  local key = type(term) == "table" and term.kind
  if (key ~= "code" and key ~= "signal") or math.type(term[key]) ~= "integer"
      or type(output.stdout) ~= "string" or type(output.stderr) ~= "string" then
    return nil, "process.exec: capability returned malformed ProcessResult"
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

function M.new(publish, executor)
  local runs, pending, sequence = {}, {}, 0

  local function done(fire, output, err)
    publish { kind = "graph.node.done", run_id = fire.run_id, node_id = fire.node_id,
      firing_id = fire.firing_id, output = output, error = err }
  end

  local function start(queue)
    local fire = queue[1]
    local params = fire.params
    sequence = sequence + 1
    queue.id = M.name .. ":" .. sequence
    pending[queue.id] = queue
    publish(action.request {
      executor = executor, id = queue.id, operation = "process.exec",
      args = { argv = params.argv, cwd = params.cwd, timeout = params.timeout },
    })
  end

  return function(body)
    if body.kind == action.result.kind then
      if body.caller ~= M.name then return end
      local queue = pending[body.id]
      if not queue then return end
      pending[body.id] = nil
      queue.id = nil
      local fire = table.remove(queue, 1)
      local output, err = result(body)
      done(fire, output, err)
      -- A failed firing ends the run; don't launch another effect while
      -- the graph is processing that failure.
      if err then
        for i, waiting in ipairs(queue) do
          queue[i] = nil
          done(waiting, nil, "process.exec skipped after failure")
        end
      elseif #queue > 0 then
        start(queue)
      end
    elseif body.kind == "graph.node.process_exec" then
      local nodes = runs[body.run_id] or {}
      runs[body.run_id] = nodes
      local queue = nodes[body.node_id] or { seen = {} }
      nodes[body.node_id] = queue
      -- Remember only IDs once work leaves the queue. An interrupt
      -- settles firings but does not end this node's lifetime.
      if queue.seen[body.firing_id] then return end
      queue.seen[body.firing_id] = true
      local params = body.params
      local valid, err = contracts.validate("process.exec", params)
      if not valid or params.cwd == "" or params.stdin ~= nil then
        done(body, nil, err or "process.exec: expected non-empty cwd and no stdin")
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
          done(fire, nil, "process.exec interrupted")
        end
      end
    end
  end
end

return M
