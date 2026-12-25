-- The `nudges` node of an agent. Everything on its way to the model comes through here, and
-- so does every way a turn can end. So this node knows whether a turn runs, and decides when
-- the model hears something new.
--
--   Prompt, Nudge, WorkflowResult ─┐            ┌─> Out                       to the model
--   Results of the tools ──────────┼─> nudges ──┤
--   Notice (comes with results) ───┤
--   Final, Failed, Cancelled ──────┘            └─> Final, Failed, Cancelled  the turn is over
--
-- What comes during a turn, such as a word of the user or the end of a workflow that the
-- agent started, must not get between a tool call and its result. So it is held, and goes
-- with the next results, or after the answer as one more round.
--
-- An agent with one task `waits_for_workflows`: its answer counts only when every workflow it
-- started has ended and it has read their results. The lead doesn't wait: the end of a workflow
-- begins a turn, unless the user stopped something. Then the user has the next word, and the
-- lead reads with it what happened meanwhile.
--
-- A turn is what happens from a prompt to its end, however many rounds that takes. It has an
-- id, which goes along with everything that the other nodes get to do for it. When a person
-- stops the agent, only this node knows which turn that is, and says so on the bus. A node that
-- hears it ends what it does for the turn, and doesn't begin what still comes. What is on its
-- way between two nodes at that moment goes on to the llm node, which writes it down without
-- asking the model. So nothing of a stopped turn is lost, and it always ends in the same place.
--
-- Between two turns only the ends of workflows are held here. They are in the saved session, and
-- a lead that is opened again finds there those that its model hasn't read. The rest is written
-- into the conversation when a turn fails.
local conversation = require("nefor.conversation_protocol")
local graph = require("nefor.graph_protocol")
local lead = require("nefor.lead_protocol")
local provider = require("nefor.provider_protocol")
local tool = require("nefor.tool_protocol")
local uuid = require("core.envelope").uuid_lite

local NOTHING = nefor.json.decode("null")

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
    tools[i] = { role = "tool", tool_call_id = result.call_id, tool_name = result.name, content = contents[i],
      -- What the chat shows of it besides.
      failed = result.failed or nil, started_workflow = result.started_workflow or nil }
  end
  for i, workflow in ipairs(of_workflows) do
    workflows[i] = { role = "user", workflow = workflow.run_id,
      content = workflow.before .. contents[#of_tools + i] .. workflow.after }
  end
  return tools, workflows
end

local function take_held(node)
  local messages = nefor.json.mark_array({})
  local tools, workflows = read_results(node)
  append(messages, tools)
  append(messages, workflows)
  append(messages, node.state.said)
  node.state.results, node.state.said, node.state.workflows = {}, {}, {}
  return messages
end

-- The next round: everything that is held goes to the model. Between two turns, that begins one.
local function ask_model(node)
  local say
  if not node.state.turn then
    node.state.turn = uuid()
    say = { conversation.turn_started { conversation_id = node.state.conversation_id, turn = node.state.turn } }
  end
  return { say = say, Out = { turn = node.state.turn, messages = take_held(node) } }
end

-- The user knows of a workflow that they stopped themselves, so the lead doesn't have to say
-- anything about it.
local function is_news(node, ended) return node.config.waits_for_workflows or not ended.stopped_by_user end

local function has_news(node)
  for _, ended in ipairs(node.state.workflows) do
    if is_news(node, ended) then return true end
  end
  return #node.state.said > 0
end

-- Returns the message that says so.
local function close_turn(node, how, reason)
  local ended = conversation.turn_ended { conversation_id = node.state.conversation_id, turn = node.state.turn,
    how = how, error = reason, running_workflows = node.state.running }
  node.state.turn, node.state.stopping, node.state.unreadable = nil, false, 0
  return ended
end

local function end_turn(node, how, value)
  return { say = { close_turn(node, how) }, [how] = value }
end

-- The model wasn't asked, or gave no answer. What is held has its place in the conversation all
-- the same: every call must have a result, and what the user said isn't said again.
local function fail(node, reason)
  local held, say = take_held(node), {}
  if #held > 0 then
    say[1] = conversation.added { conversation_id = node.state.conversation_id, messages = held }
  end
  table.insert(say, close_turn(node, "Failed", reason))
  return { say = say, Failed = reason }
end

local function hear(node, message)
  node.state.paused = false
  table.insert(node.state.said, message)
  if not node.state.turn then return ask_model(node) end
end

-- The user went back, or stopped the agent. What they said meanwhile is theirs to say again.
local function pause(node)
  if node.config.waits_for_workflows then return end
  node.state.paused = true
  local kept = {}
  for _, message in ipairs(node.state.said) do
    if message.role ~= "user" then kept[#kept + 1] = message end
  end
  node.state.said = kept
end

-- A model can write calls whose arguments aren't JSON. It hears so and tries again, but not
-- for ever.
local function gives_up(node, results)
  local unreadable = false
  for _, result in ipairs(results) do unreadable = unreadable or result.unreadable end
  node.state.unreadable = unreadable and node.state.unreadable + 1 or 0
  return node.state.unreadable >= node.services.limits.invalid_answers
end

-- === Before the node opens ===
--
-- `memory` is a list of the workflows that a model hasn't heard of, in the order in which they
-- began: { run_id, conversation_id, name, ended }. `ended` is the WorkflowResult.

local function place_of(memory, run_id)
  for i, workflow in ipairs(memory) do
    if workflow.run_id == run_id then return i end
  end
end

local function forget(memory, run_id)
  local place = place_of(memory, run_id)
  if place then table.remove(memory, place) end
end

local function forget_those_in(memory, message)
  for _, said in ipairs(message.messages or {}) do
    if said.workflow then forget(memory, said.workflow) end
  end
end

local function copy(value)
  local fields = {}
  for name, field in pairs(value) do fields[name] = field end
  return fields
end

-- No workflow goes on in another nefor.
local function was_cut_off(workflow)
  return { run_id = workflow.run_id, text = "", after = "", output_path = { present = false, value = "" },
    before = ("The workflow %s: %s"):format(workflow.name, tool.CUT_OFF) }
end

local function not_heard_of(memory, conversation_id)
  local workflows = {}
  for _, workflow in ipairs(memory) do
    if workflow.conversation_id == conversation_id then
      workflows[#workflows + 1] = workflow.ended or was_cut_off(workflow)
    end
  end
  return workflows
end

return require("nodes.ports") {
  name = "nudges",
  outputs = { "Out", "Final", "Failed", "Cancelled" },

  remembers = {
    [lead.workflow_started.kind] = function(memory, started)
      table.insert(memory, { run_id = started.run_id, conversation_id = started.conversation_id, name = started.run_name })
    end,
    [graph.deferred_reply.kind] = function(memory, reply)
      local place = place_of(memory, reply.value.run_id)
      if place then memory[place].ended = copy(reply.value) end
    end,
    -- One that was quick was the result of its call.
    [lead.workflow_ended.kind] = function(memory, ended)
      local place = place_of(memory, ended.run_id)
      if place and not memory[place].ended then table.remove(memory, place) end
    end,
    [provider.generate.kind] = forget_those_in,
    [conversation.added.kind] = forget_those_in,
  },

  open = function(node, memory)
    local conversation_id = node.id_of(node.config.llm)
    node.state = {
      conversation_id = conversation_id,
      turn = nil,       -- the id of the turn that runs
      stopping = false, -- the user stopped it, and the other nodes haven't ended yet
      paused = false,   -- the next turn begins with what the user says
      -- What the model hasn't heard, in the order in which it will.
      results = {},     -- of tools
      workflows = not_heard_of(memory, conversation_id), -- how workflows ended
      said = {},        -- notices and what the user said, which comes last, as messages
      running = 0,      -- how many workflows of the agent still run. One can end before the
                        -- result that says it started
      unreadable = 0,   -- how many answers in a row had calls that can't be read
    }
  end,

  input = {
    Prompt = function(node, text) return hear(node, { role = "user", content = text }) end,
    Nudge = function(node, said)
      return hear(node, { role = "user", content = said.text, submission_ids = said.submission_ids })
    end,

    -- What nefor itself has to say, such as which skills a project has. The results of the
    -- calls that caused it come right after it, so it never asks the model by itself.
    Notice = function(node, text)
      table.insert(node.state.said, { role = "system", content = text })
    end,

    WorkflowResult = function(node, ended)
      node.state.running = node.state.running - 1
      table.insert(node.state.workflows, ended)
      local begins = not node.state.turn and not node.state.paused and is_news(node, ended)
      if begins then return ask_model(node) end
    end,

    Results = function(node, results)
      node.state.results = results
      for _, result in ipairs(results) do
        if result.started_workflow then node.state.running = node.state.running + 1 end
      end
      if node.state.stopping then return ask_model(node) end
      if gives_up(node, results) then
        return fail(node, { code = "invalid_tool_calls",
          message = ("The model's tool calls had invalid arguments %d times in a row, so the turn has ended.")
            :format(node.services.limits.invalid_answers) })
      end
      return ask_model(node)
    end,

    Final = function(node, answer)
      if node.state.stopping then return end_turn(node, "Final", answer) end
      if has_news(node) then return ask_model(node) end
      if node.config.waits_for_workflows and node.state.running > 0 then
        return { say = { close_turn(node, "Final") } }
      end
      return end_turn(node, "Final", answer)
    end,

    Failed = fail,
    Cancelled = function(node) return end_turn(node, "Cancelled", NOTHING) end,
  },

  hears = {
    [conversation.rewound.kind] = function(node, rewound)
      if rewound.conversation_id == node.state.conversation_id then pause(node) end
    end,
  },

  cancel = function(node)
    pause(node)
    if not node.state.turn then return end
    node.state.stopping = true
    return { conversation.turn_stopped { turn = node.state.turn } }
  end,
  close = function() end,
}
