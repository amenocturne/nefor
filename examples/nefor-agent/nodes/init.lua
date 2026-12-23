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
--   model-turn                  model_turn.lua     the model of the lead or of a text agent
--   model-prompt                model_prompt.lua   one question to a fixed model
--   nudges, completion-nudges   nudges.lua         an agent's inbox: what the model is
--                                                  asked next, and when the agent is done
--   options                     options.lua        a new choice of model, on its way there
--   retry-gate                  retry_gate.lua     how often something is tried again
--   process-exec, shell-script, actions.lua        a program, a script, a Git worktree
--   worktree-create, -open
--
-- Some nodes are answered inside the process: those that only route values, the one
-- that runs an agent's tool calls (run-tool), and the models of agents that answer with
-- a value of a type. declarations.json lists every node with the types of its values
-- and says which need an actor (`run.send`, the kind of the firing). It belongs to
-- nefor's MAG library (mag/lib/nefor), whose functions make these nodes, and has to
-- match it.
--
-- One turn of the lead, or of a text agent:
--
--   prompt ─> nudges ─> model-turn ─┬─ tool calls ─> run-tool ─> results ─> nudges ─> model-turn …
--                                   └─ answer ─────> nudges ─> the agent's answer
--
-- (The lead has no inbox. Its host, lua/libs/agentic-loop, does that part.) What a
-- model turn goes through is in model/turn.lua. The other files of model/ hold a part of
-- it each:
--
--   firing.lua        which model, in which conversation, under which policy
--   messages.lua      prompts, nudges and tool results as messages for the model
--   tools.lua         the tools it is offered
--   stream.lua        the answer while it comes
--   tool_replies.lua  what the tools returned, until the turn takes it
--   compaction.lua    keeping the conversation within what the model can read
--
-- To add a node: declare it in declarations.json, answer it with a module like
-- options.lua, add that here, and give graphs a MAG function that makes it.

-- `actions` is the name of the actions actor, `tools` the names of the tools a model
-- may be offered (model/tools.lua).
return function(mag, actions, tools)
  return {
    mag.node(require("nodes.model_turn"), tools),
    mag.node(require("nodes.model_prompt")),
    mag.node(require("nodes.nudges")),
    mag.node(require("nodes.options")),
    mag.node(require("nodes.retry_gate")),
    mag.node(require("nodes.actions"), actions),
  }
end
