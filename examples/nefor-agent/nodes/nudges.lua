-- The `nudges` node, an agent's inbox: it decides what the agent's model is asked
-- next, and when the agent is done.
--
--   a prompt ────────────┐          ┌─> Prompt      the prompt, as it came
--   a nudge ─────────────┤          ├─> Resume      tool results, with the nudges
--   tool results ────────┼─> inbox ─┤               that came in the meantime
--   a workflow's result ─┤          ├─> Followup    nudges alone
--   the model's answer ──┘          └─> Answer      what the agent answers
--
-- Each of these is a wire of its own. An arrival that changes nothing for the model and
-- the agent yet gives nothing.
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
local tool_replies = require("nodes.turn.tool_replies")

local M = { name = "mag-nudges", kinds = { ["graph.node.nudges"] = true, ["graph.node.completion_nudges"] = true } }

-- One of the things an inbox gives.
local function output(wire, value) return { wire = "nefor.nudges." .. wire, value = value } end

local function list(items) return nefor.json.mark_array(items) end

-- What an input does, by its constructor. Each returns the outputs it leads to, at most
-- two: the end of a turn, and what the model is asked next.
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

  local function nudge(kind, value)
    nudges[#nudges + 1] = { constructor = kind, value = value }
    if waiting or not (working or params.one_shot) then
      working, waiting = true, false
      return output("Followup", take_nudges())
    end
  end

  local function turn_ended()
    if not params.one_shot and #nudges > 0 then return output("Followup", take_nudges()) end
    working = #prompts > 0
    if working then return output("Prompt", table.remove(prompts, 1)) end
  end

  local on = {}

  function on.Prompt(asked)
    if working then
      prompts[#prompts + 1] = asked
      return
    end
    working = true
    return output("Prompt", asked)
  end

  function on.Nudge(said) return nudge("Person", said) end

  function on.WorkflowResult(result)
    running = running - 1
    return nudge("InternalAsyncCompletion", result)
  end

  function on.Results(handle)
    -- After an interruption the model isn't asked again, so the nudges stay.
    local hold = params.hold_until_completion
    for _, result in ipairs(handle.results) do
      if result.settlement.constructor == "Interrupted" then hold = true end
      if result.settlement.constructor == "Started" then running = running + 1 end
    end
    return output("Resume", { feedback = handle, following = hold and list({}) or take_nudges() })
  end

  function on.Answer(answer)
    if params.one_shot and answer.constructor == "Ok" then
      if #nudges > 0 then return output("Followup", take_nudges()) end
      waiting = running > 0
      if waiting then return end
    end
    return output("Answer", answer), turn_ended()
  end

  function on.Completed() return turn_ended() end

  function on.Cancelled(reason)
    working, waiting, prompts, nudges = false, false, {}, {}
    if params.publish_cancelled then return output("Cancelled", reason) end
  end

  -- These answer a turn, so without one the graph is wired around the inbox.
  local needs_turn = { Results = true, Answer = true, Completed = true }

  return function(firing)
    local input = firing.input
    if needs_turn[input.constructor] and not working then
      return nil, ("nudges '%s' received feedback without an open turn; route the starting input through this node")
        :format(firing.node_id)
    end
    return { on[input.constructor](input.value) }
  end
end

function M.new(publish)
  return node.receiver(M.kinds, {
    open = function(firing) return inbox(firing.params) end,
    fire = function(decide, firing)
      local outputs, err = decide(firing)
      if err then
        if firing.input.constructor == "Results" then
          tool_replies.report_unused(publish, firing.run_id, firing.input.value, "feedback_without_waiting_turn")
        end
        return publish(node.failed(firing, err))
      end
      -- All of them leave in one answer: with two, the first could bring in another input
      -- before the next prompt was chosen.
      publish(node.answered(firing, outputs))
    end,
  })
end

return M
