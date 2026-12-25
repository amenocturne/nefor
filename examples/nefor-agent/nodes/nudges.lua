-- The `nudges` node of an agent. Everything on its way to the model comes through here, and
-- so does every way a turn can end. So this node knows whether a turn runs, and decides when
-- the model hears something new.
--
--   Prompt, Nudge, WorkflowResult ─┐            ┌─> Out                       to the model
--   Results of the tools ──────────┼─> nudges ──┤
--   Notice (comes with results) ───┤
--   Final, Failed, Cancelled ──────┘            └─> Final, Failed, Cancelled  the turn is over
--
-- What comes during a turn, such as a word of a person or the end of a workflow that the
-- agent started, must not get between a tool call and its result. So it is held, and goes
-- with the next results, or after the answer as one more round.
--
-- An agent with one task `waits_for_workflows`: its answer counts only when every workflow it
-- started has ended and it has read their results.
--
-- A turn is what happens from a prompt to its end, however many rounds that takes. It has an
-- id, which goes along with everything that the other nodes get to do for it. When a person
-- stops the agent, only this node knows which turn that is, and says so on the bus. A node that
-- hears it ends what it does for the turn, and doesn't begin what still comes. What is on its
-- way between two nodes at that moment goes on to the llm node, which writes it down without
-- asking the model. So nothing of a stopped turn is lost, and it always ends in the same place.
local conversation = require("nefor.conversation_protocol")
local uuid = require("core.envelope").uuid_lite

local NOTHING = nefor.json.decode("null")

local function user(text) return { role = "user", content = text } end

local function append(list, more)
  for _, item in ipairs(more) do list[#list + 1] = item end
end

local function path_of(result) return result.output_path.present and result.output_path.value or nil end

-- What the model reads of the results of tools and of workflows. All that it hears at once
-- share the room that a request has, so long ones are cut.
local function read_results(node)
  local of_tools, of_workflows, entries = node.state.results, node.state.workflows, {}
  for i, result in ipairs(of_tools) do
    entries[i] = { value = result.content, original_size = result.size, output_path = path_of(result) }
  end
  for i, workflow in ipairs(of_workflows) do
    entries[#of_tools + i] = { value = workflow.text, output_path = path_of(workflow) }
  end
  local contents = node.services.model_context.project_tool_contents(entries)
  local tools, workflows = {}, {}
  for i, result in ipairs(of_tools) do
    tools[i] = { role = "tool", tool_call_id = result.call_id, tool_name = result.name, content = contents[i] }
  end
  for i, workflow in ipairs(of_workflows) do
    workflows[i] = user(workflow.before .. contents[#of_tools + i] .. workflow.after)
  end
  return tools, workflows
end

-- The next round: everything that is held goes to the model. Between two turns, that begins one.
local function ask_model(node)
  local messages = nefor.json.mark_array({})
  local tools, workflows = read_results(node)
  append(messages, tools)
  append(messages, node.state.said)
  append(messages, workflows)
  node.state.results, node.state.said, node.state.workflows = {}, {}, {}
  node.state.turn = node.state.turn or uuid()
  return { Out = { turn = node.state.turn, messages = messages } }
end

local function has_news(node) return #node.state.said + #node.state.workflows > 0 end

-- What is still held waits for the next turn.
local function end_turn(node, how, value)
  node.state.turn, node.state.stopping, node.state.unreadable = nil, false, 0
  return { [how] = value }
end

local function hear(node, text)
  table.insert(node.state.said, user(text))
  if not node.state.turn then return ask_model(node) end
end

-- A model can write calls whose arguments aren't JSON. It hears so and tries again, but not
-- for ever.
local function gives_up(node, results)
  local unreadable = false
  for _, result in ipairs(results) do unreadable = unreadable or result.unreadable end
  node.state.unreadable = unreadable and node.state.unreadable + 1 or 0
  return node.state.unreadable >= node.services.limits.invalid_answers
end

return require("nodes.ports") {
  name = "nudges",
  outputs = { "Out", "Final", "Failed", "Cancelled" },

  open = function(node)
    node.state = {
      turn = nil,       -- the id of the turn that runs
      stopping = false, -- a person stopped it, and the other nodes haven't ended yet
      -- What the model hasn't heard, in the order in which it will.
      results = {},     -- of tools
      said = {},        -- what persons said and notices, as messages
      workflows = {},   -- how workflows ended
      running = 0,      -- how many workflows of the agent still run. One can end before the
                        -- result that says it started
      unreadable = 0,   -- how many answers in a row had calls that can't be read
    }
  end,

  input = {
    Prompt = hear,
    Nudge = hear,

    -- What nefor itself has to say, such as which skills a project has. The results of the
    -- calls that caused it come right after it, so it never asks the model by itself.
    Notice = function(node, text)
      table.insert(node.state.said, { role = "system", content = text })
    end,

    WorkflowResult = function(node, ended)
      node.state.running = node.state.running - 1
      table.insert(node.state.workflows, ended)
      if not node.state.turn then return ask_model(node) end
    end,

    Results = function(node, results)
      node.state.results = results
      for _, result in ipairs(results) do
        if result.started_workflow then node.state.running = node.state.running + 1 end
      end
      if node.state.stopping then return ask_model(node) end
      -- When the turn ends here, the results stay for the next one: every call must have one.
      if gives_up(node, results) then
        return end_turn(node, "Failed", { code = "invalid_tool_calls",
          message = ("The model's tool calls had invalid arguments %d times in a row, so the turn has ended.")
            :format(node.services.limits.invalid_answers) })
      end
      return ask_model(node)
    end,

    Final = function(node, answer)
      if node.state.stopping then return end_turn(node, "Final", answer) end
      if has_news(node) then return ask_model(node) end
      if node.config.waits_for_workflows and node.state.running > 0 then
        node.state.turn = nil
        return
      end
      return end_turn(node, "Final", answer)
    end,

    Failed = function(node, reason) return end_turn(node, "Failed", reason) end,
    Cancelled = function(node) return end_turn(node, "Cancelled", NOTHING) end,
  },

  hears = {},
  cancel = function(node)
    if not node.state.turn then return end
    node.state.stopping = true
    return { conversation.turn_stopped { turn = node.state.turn } }
  end,
  close = function() end,
}
