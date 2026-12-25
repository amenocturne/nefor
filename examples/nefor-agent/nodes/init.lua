-- The nodes of the MAG graphs, and who answers them.
--
-- A graph is a program of nodes and edges, written in MAG. The lead is one
-- (mag/lead.mag), and every workflow it starts is another. A node is a black box:
-- it is given a value, does its work, and gives a value back, which the graph hands
-- on along an edge. The `mag` process keeps the graph and decides when a node is due
-- (mag_process.lua). The work is done by actors of this config:
--
--   a node is due ── firing ──> its actor works ── graph.node.done ──> the graph goes on
--
-- node.lua describes a firing and what an actor owes for it. These are the nodes, by
-- what a graph's author writes, with the actor that answers each:
--
--   node                  file            what it does
--   task                  task.lua        an agent's task as a prompt, and where its answer goes
--   llm                   llm.lua         messages in, one reply of a model out
--   nudges                nudges.lua      when the model hears something new
--   compact               compact.lua     keeping the conversation within what the model can read
--   tools                 tools.lua       the tool calls of one reply, and their results
--   user                  user.lua        what the user says to the lead
--   check                 check.lua       whether the answer that an agent wrote has its type
--   repeat                repeat.lua      how often a loop goes round
--   process-exec,         actions.lua     a program, a script
--   shell-script
--   exit-code             exit_code.lua   what the end of a program means
--   run-tool              run_tool.lua    tool calls that a graph makes itself, and the lead's
--   model-turn            model_turn.lua  the model of the lead
--
-- declarations.json lists every node with the types of its values and says which need an
-- actor (`run.send`, the kind of the firing). It belongs to nefor's MAG library
-- (mag/lib/nefor), whose functions make these nodes, and has to match it.
--
-- An agent of a workflow is made of the first six (mag/lib/nefor/agent.mag draws how), without
-- `compact` when the settings turn that off. Each of them does one thing. What they have in
-- common, their ports, is in ports.lua.
--
-- The lead is a single node that does all of this itself. What a turn of it goes through is in
-- turn/phases.lua, and the other files of turn/ hold a part of it each:
--
--   firing.lua        which model, in which conversation, under which policy
--   messages.lua      prompts and tool results as messages for the model
--   tools.lua         the tools it is offered
--   stream.lua        the answer while it comes
--   tool_replies.lua  what the tools returned, until the turn takes it
--   compaction.lua    keeping the conversation within what the model can read
--
-- To change what a node does, replace its actor: put a module of your own in its place in
-- the list below. It is given the same firings and owes the same answers (node.lua), and no
-- graph has to change. exit_code.lua is the shortest example.
--
-- A new kind of node is advanced work, since MAG has to know it too: declare it in
-- declarations.json, answer it with a module that you add below, and write a MAG function
-- that makes it, for the graphs that use it.

-- `config` is what the nodes need of the rest of the config:
--
--   actions                        the name of the actions actor
--   limits, compaction_policy      those of config/settings.lua
--   registered_tools               the names of the tools the lead may be offered (turn/tools.lua)
--   system_prompt(config, run_id, node_id)
--                                  what the model of an agent is told first, for the `config` of
--                                  its llm node
--   agent_folder(run_id, node_id)  the folder of the agent that a node belongs to
--   project_notice(folder)         what an agent hears of a project when it begins to work there
--   model_settings(model)          all that a run has to know of a model that the user chose, or
--                                  nil and why it can't be used
--   chosen_at_start                { provider, model, reasoning_effort } as far as the user named
--                                  them when nefor was started
return function(mag, config)
  local model_context = require("libs.model-context").new(config.limits)
  local services = {
    limits = config.limits, compaction_policy = config.compaction_policy, system_prompt = config.system_prompt, agent_folder = config.agent_folder,
    project_notice = config.project_notice, model_settings = config.model_settings,
    chosen_at_start = config.chosen_at_start, model_context = model_context, tool_outputs = mag.tool_outputs,
  }
  return {
    mag.node(require("nodes.task"), services),
    mag.node(require("nodes.llm"), services),
    mag.node(require("nodes.nudges"), services),
    mag.node(require("nodes.compact"), services),
    mag.node(require("nodes.tools"), services),
    mag.node(require("nodes.user"), services),
    mag.node(require("nodes.check"), services),
    mag.node(require("nodes.repeat")),
    mag.node(require("nodes.actions"), config.actions),
    mag.node(require("nodes.exit_code")),
    mag.node(require("nodes.run_tool"), mag.tool_outputs),
    mag.node(require("nodes.model_turn"), config.registered_tools, model_context, config.limits.invalid_answers),
  }
end
