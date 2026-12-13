-- Each retry gate passes its input back as Continue while it has retries
-- left. Every firing after that still needs an answer: Exhausted(input).
local M = { name = "mag-retry" }

function M.new(publish)
  local runs = {}

  return function(body)
    local run, node = body.run_id, body.node_id
    local nodes = runs[run]
    if body.kind == "graph.node.cancel" then
      -- A gate answers synchronously, so an interrupt has no pending work
      -- to cancel. Only retirement ends the lifetime of its counter.
      if body.reason == "retired" and nodes then
        nodes[node] = nil
        if not next(nodes) then runs[run] = nil end
      end
      return
    end
    if body.kind ~= "graph.node.retry_gate" then return end

    if not nodes then
      nodes = {}
      runs[run] = nodes
    end
    local gate = nodes[node] or { seen = {}, used = 0 }
    nodes[node] = gate
    if gate.seen[body.firing_id] then return end
    gate.seen[body.firing_id] = true

    local done = {
      kind = "graph.node.done",
      run_id = run,
      node_id = node,
      firing_id = body.firing_id,
    }
    local maximum = body.params and body.params.max_retries
    if type(maximum) ~= "number" or maximum < 0 or maximum % 1 ~= 0 then
      done.error = string.format("retry-gate '%s': max_retries must be a non-negative integer", node)
    else
      local retry = gate.used < maximum
      if retry then gate.used = gate.used + 1 end
      done.output = {
        wire = "nefor.retry.Result",
        value = { constructor = retry and "Continue" or "Exhausted", value = body.input },
      }
    end
    publish(done)
  end
end

return M
