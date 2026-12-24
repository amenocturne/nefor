# Lua libraries

What nefor's configs are built from. None of it is built in: a config puts this folder on
`package.path` ([how](../docs/config.md#more-than-one-file)) and requires what it wants. The
comment at the top of a file says how to use it. This page is for finding the file.

The [example agent](../examples/nefor-agent/README.md) uses nearly all of it, so it is the
place to see a library at work.

## `core/`: messages and actors

| Module | What it does |
| --- | --- |
| [`core.envelope`](core/envelope.lua) | Puts a message on the bus with its sender and time (`emit_as`); makes unique ids. |
| [`core.event`](core/event.lua) | Reads a bus entry as such a message. |
| [`core.actor`](core/actor.lua) | Starts actors, those with a program and those without, and gives them the bus. |
| [`core.json_decode`](core/json_decode.lua) | Decodes a payload that many actors read, once. |

## `nefor/`: what the libraries agree on

[`nefor.actor`](nefor/actor.lua) defines an actor by the messages it takes, and
[`nefor.message_type`](nefor/message_type.lua) makes those. The messages themselves are in the
`*_protocol.lua` files: `chat`, `conversation`, `provider`, `tool`, `action`, `approval`,
`graph` (workflows), `session`, `agentic_loop` (the lead), `account_usage` and `actor`.

The rest are values that several parts have to read in the same way. The ones a config is
likely to need:

| Module | What it does |
| --- | --- |
| [`nefor.tool_display`](nefor/tool_display.lua) | How the chat shows the calls of a tool. |
| [`nefor.tool_approval`](nefor/tool_approval.lua) | The policies of agents and what a tool may answer about a call. |
| [`nefor.json_schema`](nefor/json_schema.lua) | Checks a tool's arguments; its header lists the supported part of JSON Schema. |
| [`nefor.shell`](nefor/shell.lua) | Quotes words for a shell. |
| [`nefor.error`](nefor/error.lua) | Turns any error into text. |

## `libs/`: parts to build with

For any config:

| Module | What it does |
| --- | --- |
| [`libs.json-lines-plugin`](libs/json-lines-plugin/init.lua) | An actor for a program that speaks JSON lines. |
| [`libs.sessions`](libs/sessions/init.lua) | Saves the bus to a file, and reads it when a session is opened again. |
| [`libs.tui.primitives`](libs/tui/primitives.lua) | Widgets for the terminal, such as text, a column and an input. |
| [`libs.tui.box`](libs/tui/box.lua) | A border around a widget. |
| [`libs.tui.widget`](libs/tui/widget) | Larger ones made of them: a prompt, a popup, a picker, a chat and a toast. |
| [`libs.startup`](libs/startup/init.lua) | Reads the options a config got on the command line. |
| [`libs.startup-readiness`](libs/startup-readiness/init.lua) | Waits until every program the first request needs has started. |

Tools and their approval:

| Module | What it does |
| --- | --- |
| [`libs.tool`](libs/tool/init.lua) | Makes a tool. |
| [`libs.basic-tools`](libs/basic-tools/init.lua) | `read_file`, `read_image`, `write_file`. |
| [`libs.read-only-tools`](libs/read-only-tools/init.lua) | Finds instruction files such as `AGENTS.md`, and loads skills. |
| [`libs.instruction-files`](libs/instruction-files/init.lua) | The search behind `libs.read-only-tools`. |
| [`libs.web-tools`](libs/web-tools/init.lua) | Web search and the like, for a provider that has them. |
| [`libs.tool-validator`](libs/tool-validator/init.lua) | Asks a classifier about commands, and the user about calls. |
| [`libs.actions`](libs/actions/actor.lua) | File, process and Git work, asked for by tools and by the steps of a workflow. |

An agent and its workflows:

| Module | What it does |
| --- | --- |
| [`libs.compositors.provider`](libs/compositors/provider.lua) | Makes a model provider for agents out of a client such as `plugins/openai`. |
| [`libs.compositors.gate`](libs/compositors/gate.lua) | The actor of the tool gate. It also tells agents of the instruction files in a folder. |
| [`libs.compositors.tools`](libs/compositors/tools.lua) | The actors of `basic-tools` and `git-worktree`. |
| [`libs.conversation-manager`](libs/conversation-manager/init.lua) | Keeps what was said, and makes the context of the next request from it. |
| [`libs.agentic-loop`](libs/agentic-loop/init.lua) | Runs the agent a person talks to: what it hears when, and when a request is done. |
| [`libs.lead-workflow`](libs/lead-workflow/README.md) | The tools with which an agent writes, starts and stops workflows. |
| [`libs.mag-context`](libs/mag-context/init.lua) | What a model is told about MAG. |
| [`libs.mag-workspace`](libs/mag-workspace/init.lua) | The folders with the MAG files of agents. [`program.lua`](libs/mag-workspace/program.lua) reads what MAG compiled. |
| [`libs.mock-provider`](libs/mock-provider/init.lua) | A model that answers from a function, for tests. |

What isn't listed are helpers of these.

## The others

- [`nefor-pm/`](nefor-pm/README.md) installs packages at fixed commits.
- [`meta/nefor.lua`](meta/nefor.lua) describes the `nefor` table, for editors and people.
