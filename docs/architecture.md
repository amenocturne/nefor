# Architecture

What nefor consists of, and what happens in the example agent between a prompt and its answer.
Each part explains itself at the top of its file; this page says which file that is.

```text
nefor                       keeps the terminal, or the input and output of `nefor exec`
└─ nefor-engine             starts processes, carries lines, keeps the bus
   ├─ nefor-lua-executor    runs the config: init.lua and the Lua libraries
   ├─ mag                   compiles workflows and runs them
   ├─ tool-gate             decides whether a tool call runs
   └─ …                     basic-tools, git-worktree, model providers
```

Only the engine and the executor are always there. The rest is what a config starts.

## Where something belongs

| Folder | What is in it | What must not get in |
| --- | --- | --- |
| `engine/` | Processes, lines, the bus. | Anything about what the lines say: messages, Lua, sessions, agents. `just check engine-boundary` keeps Lua out. |
| `executor/` | Lua and the `nefor` table. | What a single config wants. |
| `plugins/` | Work for programs: HTTP, files, compiling, drawing. | Knowledge of the config or of other plugins. |
| `lua/` | What more than one config can use. | Choices. A library takes them as arguments. |
| `examples/` | The choices: which parts, how they are connected, what is allowed. | |
| `mag/lib/` | The types and functions workflows are written with. | |
| `wrapper/` | `nefor`: command line, terminal, sockets, logs. | What the screen shows. |

A test for a plugin: could you use it from a shell, for something else? If it names another
plugin or decides something for the whole agent, that part belongs in Lua.
The [manifesto](manifesto.md) has the reasons.

## A prompt and its answer

This is the way through the example agent. The map of its files is at the top of
[`init.lua`](../examples/nefor-agent/init.lua), and the list of its actors in
[`actors.lua`](../examples/nefor-agent/actors.lua). All messages are on the bus unless
it says otherwise.

1. **The chat** ([`frontend/`](../examples/nefor-agent/frontend/startup.lua)) turns a key press into
   `chat.input.submit`. It is a state, a function that changes it and one that draws it. `nefor` only
   draws what it gets, and `nefor exec` uses the same actor without a screen.
2. **The loop** ([`agentic-loop`](../lua/libs/agentic-loop/init.lua)) keeps prompts and results of workflows
   in one list, in the order in which they came, and begins a turn with everything that waits. A result belongs to
   the turn that runs; a prompt waits for the next one. The loop also knows when a request is over,
   which can take several turns.
3. **MAG** ([`plugins/mag`](../plugins/mag/README.md)) runs the lead as a graph that stays open for
   the session. It decides which node is due and moves values between them. What a node does, such
   as asking a model or running tool calls, is done by actors in
   [`nodes/`](../examples/nefor-agent/nodes/init.lua).
4. **The provider** ([`compositors/provider`](../lua/libs/compositors/provider.lua)) is asked by
   the node that needs a model. It builds the messages from its own copy of the conversation and
   calls the plugin's client.
5. **Tool calls** in the answer go to the [gate](../plugins/tool-gate/README.md), which asks the
   tool what the call means, decides, and lets it run. Results go back to the model, until it answers without
   a tool call.
6. **The conversation manager** ([`conversation-manager`](../lua/libs/conversation-manager/domain.lua))
   records every message, call and result as a fact with a number. Whoever shows or sends a
   conversation makes it from these facts: the chat, the provider, `nefor exec`. Nobody else
   keeps a transcript.
7. **Sessions** ([`sessions`](../lua/libs/sessions/init.lua)) writes the bus to the session's file.

A **workflow** is a graph like the lead's. An agent writes it in MAG and starts it with
`mag-apply`; [`lead-workflow`](../lua/libs/lead-workflow/README.md) compiles it, has it approved
as a whole and brings back its result. Its programs and Git worktrees run through the
[actions actor](../lua/libs/actions/actor.lua), which also serves the file tools.

Some things are too long for the bus, where every actor would read them and the session would
save them: the text of a file, the content of a model's request. They go from one actor to
another directly, and a short message on the bus keeps the order. `actors.lua` lists them.

## The conversation

A message follows the one that was last when it started. Going back to an earlier message
only moves that place; what comes next is a new branch, and the old one stays in the file.
Facts about a branch, such as a compaction, count only on that branch.

A message can be marked `diagnostic`: the model reads it and the chat doesn't show it. An answer
that broke off is `discarded`: it stays in the file and nobody reads it.

A provider can return something with an answer that only it understands, such as encrypted
thinking. It is kept with that message and sent back only to the same provider and model.

For a single model-facing tool result, send `conversation.tool_result.request` with `request_id`, the actual `conversation_id`, and `tool_call_id`. The manager echoes the IDs on `conversation.tool_result.reply` with either `text` (including any truncation marker) or `error.code`. If the successful settlement carries an advertised full-output path, the live lookup checks only that path for existence; it can return `full_tool_output_unavailable = true` alongside the unchanged `text`. This does not read the file contents or distinguish missing from inaccessible, and neither saved-row reconstruction nor provider context checks the path. The lookup reads the current history branch independently of the compaction cutoff and waits for no future facts: a missing, ambiguous, unsettled, or non-text result is an immediate error. The raw session bus log can contain the lookup and reply, including the availability flag. They are not canonical facts, and saved-row reconstruction does not restore that flag: another live lookup checks the advertised path again. The example agent sets `inspector_result_timeout_ms` to 5000; it can be overridden in `config/local.lua`. Recorded conversation facts, not lookup replies, rebuild canonical history from saved rows.

## The model of a session

`/model` is a request, not a fact: `chat.model.set` asks, the provider answers with
`chat.model.set_ack` or `chat.model.set_failed`, and only then the chat and the loop
use the new model. Nothing checks beforehand whether a provider has a model.

Each turn of the lead and each workflow gets a snapshot of the models it may use when it starts
([`model_snapshot.lua`](../examples/nefor-agent/runtime/model_snapshot.lua)). A later `/model`
doesn't change what already runs.

A long conversation is shortened by the provider (`compact` of `plugins/chatgpt`). The facts
stay, and the shortened version stands in for them in the next request.
`compaction_policy` in [`config/settings.lua`](../examples/nefor-agent/config/settings.lua)
says when it happens by itself. How full the context is comes from the token count of the last
finished answer; it is never estimated.

## MAG modules

MAG itself knows no agents. Its compiler turns a program into data, and nefor's library in
[`mag/lib/nefor/`](../mag/lib/nefor.mag) says what the data means. The modules that authors
write with are public: `contracts`, `workflow`, `shell`, `process`, `path`, `worktree`,
`collections`, `retry` and `actors`. `import nefor.{...}` gives their names. The others
build graphs from them and are not for authors. A private module may import a public one that only
has types, never one with functions.

"Public" means that a model is told about it. The list is
[`config/mag-authoring.lua`](../examples/nefor-agent/config/mag-authoring.lua); a module that
isn't on it can still be imported. Moving a type to another module makes it another
type, for the running graphs too.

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
