-- Each inbox queues prompts separately from nudges. A persistent inbox
-- can start a turn for a nudge alone; a worker revises its candidate instead.
-- A worker whose workflows are still running does nothing after its answer:
-- each result starts another turn, and only an answer with none left counts.
-- The graph projects the answer and next release from one decision so an
-- answer cannot trigger another input before we've chosen the next prompt.
local M = { name = "mag-nudges" }

local function variant(tag, value)
  return { constructor = tag, value = value }
end

local function empty(tag)
  return variant(tag, nefor.json.decode("null"))
end

local function inbox(params)
  local active, prompts, held = false, {}, {}
  -- A result can arrive before the batch that says its workflow started, while
  -- a slower call of that batch still runs. The count is right in either order.
  local running, waiting = 0, false

  local function take()
    local batch = held
    held = {}
    nefor.json.mark_array(batch)
    return batch
  end

  local function advance()
    if not params.one_shot and #held > 0 then return variant("Followup", take()) end
    active = #prompts > 0
    if active then return table.remove(prompts, 1) end
  end

  return function(body)
    local tag, value = body.input.constructor, body.input.value
    if tag == "Cancelled" then
      active, waiting, prompts, held = false, false, {}, {}
      if params.publish_cancelled then return nil, variant("Cancelled", value) end
    elseif tag == "Prompt" or tag == "Projected" then
      if tag == "Projected" then
        local evidence = body.metadata[1]
        value = { messages = evidence.messages or { { role = "user", content = value.content } } }
      end
      local prompt = variant(tag == "Prompt" and "Start" or "Projected", value)
      if not active then
        active = true
        return prompt
      end
      prompts[#prompts + 1] = prompt
    elseif tag == "Nudge" or tag == "WorkflowResult" then
      if tag == "WorkflowResult" then running = running - 1 end
      held[#held + 1] = variant(tag == "Nudge" and "Person" or "InternalAsyncCompletion", value)
      if waiting or (not active and not params.one_shot) then
        active, waiting = true, false
        return variant("Followup", take())
      end
    elseif not active then
      return nil, nil, "nudges '" .. body.node_id .. "' received feedback without an open turn; route the starting input through this node"
    elseif tag == "Results" then
      local hold = params.hold_until_completion
      for _, ref in ipairs(value.results) do
        if ref.settlement.constructor == "Interrupted" then hold = true end
        if ref.settlement.constructor == "Started" then running = running + 1 end
      end
      local following = hold and nefor.json.mark_array({}) or take()
      return variant("Resume", { feedback = value, following = following })
    elseif tag == "Answer" then
      if params.one_shot and value.constructor == "Ok" then
        if #held > 0 then return variant("Followup", take()) end
        waiting = running > 0
        if waiting then return end
      end
      return advance(), variant("Answer", value)
    elseif tag == "Completed" then
      return advance()
    else
      return nil, nil, "unknown nudges input: " .. tostring(tag)
    end
  end
end

function M.accepts(kind)
  return kind == "graph.node.nudges" or kind == "graph.node.completion_nudges"
end

function M.new(publish)
  local runs = {}
  return function(body)
    local run, node = body.run_id, body.node_id
    local nodes = runs[run]
    if body.kind == "graph.node.cancel" then
      -- The model's Cancelled edge closes an interrupted turn. Retirement
      -- ends the entire instance, including any prompts it hasn't started.
      if nodes and body.reason == "retired" then
        nodes[node] = nil
        if not next(nodes) then runs[run] = nil end
      end
      return
    end
    if not M.accepts(body.kind) then return end
    nodes = nodes or {}
    runs[run] = nodes
    -- Receipt consumption is single-use and receive settles synchronously.
    -- Only the queues and open turn have to survive between firings.
    local receive = nodes[node] or inbox(body.params)
    nodes[node] = receive
    local done = { kind = "graph.node.done", run_id = run, node_id = node, firing_id = body.firing_id }
    local release, outcome, err = receive(body)
    if err then
      if body.input.constructor == "Results" then
        require("runtime.mag-result-index").unused({ run_id = run, publish = publish }, body.input.value,
          "feedback_without_waiting_turn")
      end
      done.error = err
    else
      local dispatch = release and variant("Send", release) or empty("Held")
      if body.kind == "graph.node.nudges" then
        done.output = { wire = "nefor.nudges.Decision", value = { outcome or empty("Pending"), dispatch } }
      else
        done.output = { wire = "nefor.nudges.Dispatch", value = dispatch }
      end
    end
    publish(done)
  end
end

return M
