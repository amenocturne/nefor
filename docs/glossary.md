# Glossary

Words that mean something particular in nefor.

| Word | Meaning |
| --- | --- |
| **Config** | A folder with an `init.lua`. It decides everything ([Writing a config](config.md)). |
| **Engine** | The program that starts processes, carries their lines and orders the bus. Knows nothing else. |
| **Executor** | The program that runs a config's Lua. The engine starts it first. |
| **`nefor`** | The command in front of both, with the terminal. Its code is in `wrapper/`. |
| **Bus** | The list of messages everyone in a config can read and add to ([The bus and its processes](protocol.md)). |
| **Entry**, **body**, **kind** | An entry is one line of the bus. Between nefor's libraries it is JSON with a `body`, and the body's `kind` says what the message is. |
| **Actor** | A part of a config that listens to the bus and has a state of its own. It is Lua, not a process, but it can have one. |
| **Node**, **MAG actor** | A step of a workflow, inside the `mag` program. It gets values along the edges of its graph and has nothing to do with the bus. |
| **Plugin** | A program with the Lua that starts it ([Writing a plugin](plugin-authoring.md)). |
| **MAG** | The language workflows are written in. |
| **Workflow**, **run** | A MAG program with agents and commands as its steps, and one execution of it. |
| **Lead** | The agent a person talks to. |
| **Worker** | An agent inside a workflow. |
| **Gate** | The plugin `tool-gate`, which decides whether a tool call runs. |
| **Policy**, **mode** | What an agent may do (`ReadOnly`, `Default`), and how careful nefor is at the moment (`safe`, `auto`, `yolo`) ([Permissions](../examples/nefor-agent/docs/permissions.md)). |
| **Toolset** | The tools an agent has, with its policy. |
| **Session** | One conversation with everything that happened in it, in one file. |
| **Turn** | What an agent does from a message until it answers without calling a tool. |
| **Compaction** | Shortening a conversation so that it fits the model again. |
