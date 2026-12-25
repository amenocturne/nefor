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
--   node                        actor              what it does
--   model-turn                  model_turn.lua     the model of the lead or of an agent
--   structured-turn             the same           … whose answer has a type (turn/draft.lua)
--   model-prompt                model_prompt.lua   one question to a fixed model
--   nudges, completion-nudges   nudges.lua         an agent's inbox: what the model is
--                                                  asked next, and when the agent is done
--   adapter                     adapter.lua        an agent's task as a message for its model
--   run-tool                    run_tool.lua       the tool calls of a model, or of the graph itself
--   options                     options.lua        a new choice of model, on its way there
--   repeat                      repeat.lua         how often a loop goes round
--   process-exec, shell-script, actions.lua        a program, a script, a Git worktree
--   worktree-create, -open
--   exit-code                   exit_code.lua      what the end of a program means
--
-- declarations.json lists every node with the types of its values and says which need an
-- actor (`run.send`, the kind of the firing). It belongs to nefor's MAG library
-- (mag/lib/nefor), whose functions make these nodes, and has to match it.
--
-- One turn of the lead, or of a worker:
--
--   prompt ─> nudges ─> model-turn ─┬─ tool calls ─> run-tool ─> results ─> nudges ─> model-turn …
--                                   └─ answer ─────> nudges ─> the agent's answer
--
-- (The lead has no inbox. Its host, lua/libs/agentic-loop, does that part.) What a
-- model turn goes through is in turn/phases.lua. The other files of turn/ hold a part of
-- it each:
--
--   firing.lua        which model, in which conversation, under which policy
--   messages.lua      prompts, nudges and tool results as messages for the model
--   tools.lua         the tools it is offered
--   stream.lua        the answer while it comes
--   draft.lua         the draft of an answer with a type
--   answer_type.lua   what MAG says about that type
--   tool_replies.lua  what the tools returned, until the turn takes it
--   compaction.lua    keeping the conversation within what the model can read
--
-- To change what a node does, replace its actor: put a module of your own in its place in
-- the list below. It is given the same firings and owes the same answers (node.lua), and no
-- graph has to change. options.lua is the shortest example.
--
-- A new kind of node is advanced work, since MAG has to know it too: declare it in
-- declarations.json, answer it with a module that you add below, and write a MAG function
-- that makes it, for the graphs that use it.

-- `actions` is the name of the actions actor, `tools` the names of the tools a model
-- may be offered (turn/tools.lua), and `limits` those of config/settings.lua.
return function(mag, actions, tools, limits)
  local model_context = require("libs.model-context").new(limits)
  return {
    mag.node(require("nodes.adapter"), mag.tool_outputs, model_context),
    mag.node(require("nodes.run_tool"), mag.tool_outputs),
    mag.node(require("nodes.model_turn"), tools, model_context, limits.invalid_answers),
    mag.node(require("nodes.model_prompt"), model_context),
    mag.node(require("nodes.nudges")),
    mag.node(require("nodes.options")),
    mag.node(require("nodes.repeat")),
    mag.node(require("nodes.actions"), actions),
    mag.node(require("nodes.exit_code")),
  }
end
