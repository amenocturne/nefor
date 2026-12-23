-- The `nudges` node, an agent's inbox: it decides what the agent's model is asked
-- next, and when the agent is done.
--
--   a prompt ───────┐           ┌─> Start, Projected   a prompt
--   a nudge ────────┤           │
--   tool results ───┼─> inbox ──┼─> Resume             tool results, with the nudges
--   a workflow's ───┤           │                      that came in the meantime
--   result          │           └─> Followup           nudges alone
--   the model's  ───┘
--   answer                      ──> Answer             the agent's answer
--
-- The model works on one prompt at a time; other prompts wait. A nudge is
-- something said while the model works, by the person or by a workflow that
-- ended. It reaches the model with the next tool results, or after the answer.
--
-- An inbox is one of two kinds. A persistent one takes prompts for as long as its
-- run lasts, and a nudge can start a turn. One with `one_shot` belongs to a
-- worker, which has one task: its answer counts only when no nudge is left and
-- every workflow it started has ended. Until then each of their results is
-- another turn.
--
-- `completion-nudges` is the same for a model whose answer goes elsewhere. It
-- hears only that the turn ended (Completed).
local node = require("nodes.node")
local tool_replies = require("nodes.model.tool_replies")

local M = { name = "mag-nudges", kinds = { ["graph.node.nudges"] = true, ["graph.node.completion_nudges"] = true } }

local function variant(constructor, value)
  return { constructor = constructor, value = value }
end

local function empty(constructor)
  return variant(constructor, nefor.json.decode("null"))
end

local function list(items) return nefor.json.mark_array(items) end

-- What an input does, by its constructor. Each returns what the model is asked
-- next, if anything, and what the graph is told of the turn, if anything.
local function inbox(params)
  local working = false -- the model has a turn
  local waiting = false -- it has answered, and workflows it started still run
  local running = 0     -- how many of them; a result can come before the batch
                        -- that says its workflow started, so it can be negative
  local prompts, nudges = {}, {}

  local function take_nudges()
    local taken = list(nudges)
    nudges = {}
    return taken
  end

  local function prompt(value)
    if working then
      prompts[#prompts + 1] = value
      return
    end
    working = true
    return value
  end

  local function nudge(value)
    nudges[#nudges + 1] = value
    if waiting or not (working or params.one_shot) then
      working, waiting = true, false
      return variant("Followup", take_nudges())
    end
  end

  local function turn_ended()
    if not params.one_shot and #nudges > 0 then return variant("Followup", take_nudges()) end
    working = #prompts > 0
    return table.remove(prompts, 1)
  end

  local on = {}

  function on.Prompt(text) return prompt(variant("Start", text)) end

  -- A task that isn't text. The messages it was turned into travel beside it.
  function on.Projected(task, metadata)
    return prompt(variant("Projected",
      { messages = metadata[1].messages or { { role = "user", content = task.content } } }))
  end

  function on.Nudge(said) return nudge(variant("Person", said)) end

  function on.WorkflowResult(result)
    running = running - 1
    return nudge(variant("InternalAsyncCompletion", result))
  end

  function on.Results(handle)
    -- After an interruption the model isn't asked again, so the nudges stay.
    local hold = params.hold_until_completion
    for _, result in ipairs(handle.results) do
      if result.settlement.constructor == "Interrupted" then hold = true end
      if result.settlement.constructor == "Started" then running = running + 1 end
    end
    return variant("Resume", { feedback = handle, following = hold and list({}) or take_nudges() })
  end

  function on.Answer(answer)
    if params.one_shot and answer.constructor == "Ok" then
      if #nudges > 0 then return variant("Followup", take_nudges()) end
      waiting = running > 0
      if waiting then return end
    end
    return turn_ended(), variant("Answer", answer)
  end

  function on.Completed() return turn_ended() end

  function on.Cancelled(reason)
    working, waiting, prompts, nudges = false, false, {}, {}
    return nil, params.publish_cancelled and variant("Cancelled", reason) or nil
  end

  -- These answer a turn, so without one the graph is wired around the inbox.
  local needs_turn = { Results = true, Answer = true, Completed = true }

  return function(firing)
    local input = firing.input
    if needs_turn[input.constructor] and not working then
      return nil, nil, ("nudges '%s' received feedback without an open turn; route the starting input through this node")
        :format(firing.node_id)
    end
    return on[input.constructor](input.value, firing.metadata)
  end
end

function M.new(publish)
  return node.receiver(M.kinds, {
    open = function(firing) return inbox(firing.params) end,
    fire = function(decide, firing)
      local next_input, outcome, err = decide(firing)
      if err then
        if firing.input.constructor == "Results" then
          tool_replies.report_unused(publish, firing.run_id, firing.input.value, "feedback_without_waiting_turn")
        end
        return publish(node.failed(firing, err))
      end
      -- The turn's outcome and the next input leave in one answer: with two, the
      -- first could bring in another input before the next one was chosen.
      local dispatch = next_input and variant("Send", next_input) or empty("Held")
      if firing.kind == "graph.node.completion_nudges" then
        publish(node.done(firing, "nefor.nudges.Dispatch", dispatch))
      else
        publish(node.done(firing, "nefor.nudges.Decision", { outcome or empty("Pending"), dispatch }))
      end
    end,
  })
end

return M
