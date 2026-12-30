# Architecture

What nefor consists of, and what happens in the example agent between a prompt and its answer.
Follow the links to the code responsible for each step.

```text
nefor                       keeps the terminal, or the input and output of `nefor exec`
└─ nefor-engine             starts processes, carries lines, orders the bus
   ├─ nefor-lua-executor    runs the config: init.lua and the Lua libraries
   ├─ mag                   compiles workflows and runs them
   ├─ tool-gate             decides whether a tool call runs
   └─ …                     basic-tools, model providers
```

Only the engine and the executor are always there. The rest is what a config starts.

## Where something belongs

| Folder | What is in it | What must not get in |
| --- | --- | --- |
| `engine/` | Processes, lines, the bus. | Anything about what the lines say: messages, Lua, sessions, agents. `just check engine-boundary` keeps Lua out. |
| `executor/` | Lua and the `nefor` table. | What a single config wants. |
| `plugins/` | Lua packages and the programs some of them start for HTTP, files or workflows. | Choices that belong to a config. |
| `lua/` | What more than one config can use. | Choices. A library takes them as arguments. |
| `examples/` | The choices: which parts, how they are connected, what is allowed. | |
| `plugins/mag/lib/` | The types and functions workflows are written with. | |
| `wrapper/` | `nefor`, its command line, terminal renderer, sockets and logs. | What a config chooses to show. |

Could another config use the plugin on its own? The [mock provider](../plugins/mock/lua/mock/init.lua)
streams any answer a Lua function gives it. The [example](../examples/nefor-agent/mock-provider/init.lua)
decides what that answer is. For a plugin with a program, a second question is whether
you could use that program from a shell.
The [plugin principles](../plugins/README.md#principles) and [general principles](principles.md) explain why.

## A prompt and its answer

This is the way through the example agent. The map of its files is at the top of
[`init.lua`](../examples/nefor-agent/init.lua), and the list of its actors in
[`actors.lua`](../examples/nefor-agent/actors.lua). All messages are on the bus unless
it says otherwise.

1. **The chat** ([`frontend/`](../examples/nefor-agent/frontend/startup.lua)) turns a key press into
   `chat.input.submit`. It is a state, a function that changes it and one that draws it. `nefor` only
   draws what it gets, and `nefor exec` uses the same actor without a screen.
2. **The lead** ([`lead.mag`](../examples/nefor-agent/mag/lead.mag)) is the agent that answers: a graph
   that runs as long as the session is open. Its node [`user`](../examples/nefor-agent/nodes/user.lua)
   hears the prompt and gives it to the graph. While a turn runs, it keeps what the user says until the
   turn is over. The node [`nudges`](../examples/nefor-agent/nodes/nudges.lua) decides when the model hears
   of prompts, results of tools and ends of workflows, and says when a turn begins and ends.
3. **MAG** ([`plugins/mag`](../plugins/mag/README.md)) runs this graph, and those of workflows. It
   decides which node is due and moves values between them. What a node does, such as asking a model
   or running tool calls, is done by actors in [`nodes/`](../examples/nefor-agent/nodes/init.lua).
4. **The provider** ([`runtime/provider_actor.lua`](../examples/nefor-agent/runtime/provider_actor.lua)) is asked by
   the node that needs a model. It builds the messages from its own copy of the conversation and
   calls the plugin's client.
5. **Tool calls** in the answer go to the [gate](../plugins/tool-gate/README.md), which asks the
   tool what the call means, decides, and lets it run. Results go back to the model, until it answers without
   a tool call. The [example](../examples/nefor-agent/runtime/gate.lua) adds reminders about instruction files.
6. **The conversation** is what the bus says to and from the model. Whoever needs it puts it together
   from there and keeps a copy of its own: the chat, the provider, the nodes that ask a model. All of them
   use [`conversation-history`](../lua/libs/conversation-history/init.lua), so the copies are the same.
7. **Sessions** ([`sessions`](../lua/libs/sessions/init.lua)) writes the bus to the session's file.

The answer is complete when no turn runs and no workflow of the lead does. `nefor exec` ends then.

A **workflow** is a graph like the lead's. A worker can be compiled once and run
for each item of a list that a planner returns. An agent writes it in MAG and starts it with `mag-apply`;
[`lead-workflow`](../lua/libs/lead-workflow/README.md) compiles it, has it approved as a whole
and brings back its result. An agent in it is made like the lead
([`nefor/agent.mag`](../plugins/mag/lib/nefor/agent.mag)), of a few nodes of the config that the graph connects:
one asks the model, one runs the tools, one decides when the model hears something, one keeps the
conversation short enough, and one checks an answer that has a type. Its commands run through the
[actions actor](../lua/libs/actions/actor.lua), which also serves the file tools.

Some things are too long for the bus, where every actor would read them and the session would
save them, such as the text of a file. They go from one actor to another directly, and a short
message on the bus keeps the order. `actors.lua` lists them.

## The conversation

A request says only what is new for the model, and names the conversation. The provider's copy has the
rest. Nobody numbers the messages: everybody reads the bus in the same order.

When the user goes back to an earlier prompt, what came after it is gone from every copy, also
a compaction from that time. The session's file still has it.

What the model said before it was stopped stays in the conversation. When an attempt broke off and was
asked for again, only the attempt that was completed counts.

A session that is opened again can have ended in the middle of something. Then every call without a
result gets one that says so, since a model can't be asked while one is missing.

A provider can return something with an answer that only it understands, such as encrypted
thinking. It is kept with that message and sent back only to the same provider and model.

## The model of a session

`/model` is a request, not a fact: `chat.model.set` asks, and the provider answers with
`chat.model.set_ack` or `chat.model.set_failed`. Nothing else checks whether a provider has a model.
The node `user` uses the new one from the next turn on and says so with `lead.model_in_use`
([`nodes/model_choice.lua`](../examples/nefor-agent/nodes/model_choice.lua)). Until then the chat
shows it above the prompt.

Each workflow gets a snapshot of the models it may use when it starts
([`model_snapshot.lua`](../examples/nefor-agent/runtime/model_snapshot.lua)). A later `/model`
doesn't change what already runs.

A long conversation is shortened by the provider (`compact` of `plugins/chatgpt`). The messages
stay, and the shortened version stands in for them in the next request.
`compaction_policy` in [`config/settings.lua`](../examples/nefor-agent/config/settings.lua)
says when it happens by itself. How full the context is comes from the token count of the last
finished answer; it is never estimated.

## MAG modules

MAG itself knows no agents. Its compiler turns a program into data, and nefor's library
says what the data means. [`plugins/mag/lib/nefor.mag`](../plugins/mag/lib/nefor.mag) lists what a workflow
can import from `nefor`, such as `traverse`. Some names come from other modules directly.
The [review loop](../examples/nefor-agent/mag/lib/review/inferred.mag) imports `derive` from
`nefor.derive`.

The example agent's [`config/mag-authoring.lua`](../examples/nefor-agent/config/mag-authoring.lua)
gives the model a short index of modules and their purposes. The model can ask
`mag-inspect` for declarations, documentation and source. Each caller’s workspace
is a module root alongside the configured libraries. The index is a guide, so
a workflow can also import modules outside that list.
[Inside the Library](../plugins/mag/docs/workflows/07.%20Inside%20the%20Library.md) shows how to make
nodes and connect their ports. Moving a type to another module makes it another type,
for the running graphs too.

Compiled programs are kept in `mag/cache` of the data folder, for all sessions.
The compiler does one job at a time and lets a few wait; how graphs run is in
[`plugins/mag/docs/`](../plugins/mag/docs/actor-model.md).

## Starting and stopping

[`runtime/packages.lua`](../examples/nefor-agent/runtime/packages.lua) installs what is missing
before anything else, and may wait for it. After that the config calls
`nefor.engine.refuse_sync_processes()`: Lua runs one function at a time, so a single
`nefor.engine.exec` would hold up every actor.

The chat opens at once and takes a prompt when every program the first request needs has said
that it is there ([`startup-readiness`](../lua/libs/startup-readiness/init.lua)).

[`runtime/shutdown.lua`](../examples/nefor-agent/runtime/shutdown.lua) stops everything in an
order that lets running work end: agents, then `mag`, then the other programs, and the
session's file last. `nefor` passes on Ctrl+C and SIGTERM. If `nefor` is killed, the config sees its
socket close and stops by itself; if the engine is killed, the programs see their stdin end.

A plugin that starts commands gives each a process group and kills the group when the command is
cancelled or its own stdin ends. Something that leaves the group on purpose is on its own.

## Certificates

The providers use `crates/nefor-provider-toolkit` for HTTPS. It trusts the public
certificates that come with it and those of the system, such as the macOS keychain, so a company's own
certificate works when the system knows it.
