# Changelog

## v0.5.0

A config made from the `starter` of 0.4.0 does not start with this version: programs, messages, settings and MAG have all changed. The quickest way is to take the new example agent and put your choices into its `config/local.lua` ([Configuration](examples/nefor-agent/docs/configuration.md)). For Lua and MAG of your own, the sections below say what to write instead. Sessions of 0.4.0 may not open.

### What breaks: the agent's settings

- **`starter/` is `examples/nefor-agent/`.** `config/init.lua` is now `config/settings.lua` with what most people change, `config/providers.lua` and `config/classifier.lua`. `config/local.lua` can replace any setting for one machine. The bus sender `starter` is `example-agent`.
- **Names of settings:** `default_provider` is `provider`, `default_model` is a model for each provider in `models` (or `model` in `config/local.lua`), and both reasoning efforts are `reasoning_effort`. Without a choice the agent starts with the mock model, not with ChatGPT.
- **A wrong setting stops the start** and says what and where it is: a misspelt name, a wrong kind of value, a provider or folder that doesn't exist, a provider without a model.
- **`tool_gate.auto_tools`, `prompt_tools` and `default_action` are gone**, and so are the gate's `--auto`, `--prompt` and `--default`. A tool says for each call whether it is safe. Choose with `write_folders` in the settings and with the flags in `config/classifier.lua`; `--deny TOOL` stays.
- **`orchestration_profiles` is gone.** The agents of a workflow use the model that was chosen when it started; `runtime/model_snapshot.lua` is the place to give them others.
- **Providers:** the program takes its key over its input, so `--api-key` and `--model` in `extra_args` are gone. Use `static_token`, `OPENAI_PROVIDER_API_KEY` and `model`.
- **`mag/lib/nefor/toolsets.json` says which agent has which tools**, with the policy of each toolset (`ReadOnly` or `Default`) and the tool that starts workflows (`starts_workflows`).
- **The tools have changed.** `mag` is `mag-apply`, `graph-status` is `mag-status` and `terminate-graph` is `mag-terminate`. `edit_file` is `write_file` with an `old_string`. `bash` is a step of a workflow, `nefor.shell` or `nefor.process`. `mag-eval`, `write-review`, `submit-plan`, `python-read`, `list_dir`, `search_text` and `instructions` are gone. `discover_instruction_files` has no `unread_only`.
- **Tools of your own** go into `tools.lua`, and the actor that has them is called `own-tools`.
- **Chat commands:** `/mode`, `/approve`, `/reject` and `/debug` are gone. A workflow is approved as a whole before it starts.
- **The limits on sizes and counts are in one table**, `limits` in `config/settings.lua`: how much a model reads of a result, how large a file or a picture may be, how much of a command's output is kept, how many prompts are remembered, and so on. The programs and libraries have none of their own any more, so whoever uses them names them: `limits` for the file tools and the actor of the gate, `max_result_bytes`, `quick_workflow_ms` and `status_pause_ms` for `libs.lead-workflow`, and five options for the program `basic-tools`. `libs.model-context-policy` is gone; `libs.model-context.new(limits)` takes its place.
- **How long to wait for a provider is all in `config/providers.lua`.** A `transport_retry` of your own, or the `retry` of `openai.start`, also needs `connect_timeout_ms` and `short_request_timeout_ms`. A ChatGPT entry can have both, and `max_delay_ms`.
- **Where a pasted picture goes** is `pasted_images_folder` in `config/settings.lua`, or `false` for no pasting. For a config of your own it is `pasted_images` of the `text_input`; without it, pictures aren't pasted.
- **The permission mode `normal` is gone:** it was an old name for `safe`.
- `NEFOR_STARTER_CHAT_DIR`, `NEFOR_STARTER_CONFIG_DIR`, `NEFOR_PLUGIN_DIR`, `NEFOR_USE_REPO_PLUGIN_BINS` and `NEFOR_READ_IMAGE_DEBUG_DIR` do nothing any more. `NEFOR_DEV_DIR` names a checkout of nefor to use.

### What breaks: the command line

- **`nefor run --session ID` is `nefor resume ID`**, and `nefor plugin agentic-cli "question"` is `nefor exec --one-shot "question"`. `--plugin-dir` is gone.
- **The Nix flake and the Home Manager module are gone.** Install from source, a release archive or Homebrew.
- An `init.lua` that doesn't load or raises an error ends nefor with exit status 2, like every other wrong configuration. It was 1.
- The engine, the Lua executor and the providers log only warnings and errors, for the terminal into `logs/nefor.log` of the data folder. `RUST_LOG=info` brings the rest back.

### What breaks: Lua

- **A config can compile and run workflows with [the MAG client](plugins/mag/README.md#from-a-config).** Use `require("mag-plugin").start` with a node declarations file.
- **File operations are in [the `basic-tools` plugin](plugins/basic-tools/README.md).** Use `require("basic-tools").start` to read and write files. The example's tool definitions, permissions and actor moved from `libs.basic-tools` and `libs.compositors.tools` to `examples/nefor-agent/runtime/files/`.

- **Start programs with `nefor.spawn { command, on_stdout, on_stderr, on_exit }`** instead of `nefor.plugins.spawn`. It returns a handle with `:write(line)`, `:close()` and `:kill()`. What a program writes goes only to your functions; without `on_stderr`, those lines are gone.
- **NCP is gone**, with `lua/core/ncp.lua`, the crates `nefor-protocol` and `nefor-plugin-sdk`, the program `mock-plugin` and the global `dispatch`. A plugin reads and writes lines; ours write `{"ready":true}` first and then JSON ([Writing a plugin](docs/plugin-authoring.md)).
- **Functions that can fail return `nil, err`** and don't raise: `nefor.json.decode` and `encode`, and `nefor.spawn` when the program can't start. `local ok, value = pcall(nefor.json.decode, text)` now gives `true, nil` for invalid JSON, so check the value. JSON `null` is a value of its own, equal to `nefor.json.decode("null")`.
- **Old messages of a session don't come back on the bus.** An actor that needs them has `read_old(rows, saved_count)`, which is called once before `receive_msg` gets new ones. `lua/core/history_replay.lua` and `sessions.resume_request` are gone, and `nefor.bus.on_event` sees only new entries. `nefor.bus.on_entry(handler, start?)` reads from a position.
- **One engine runs one session.** To open another, the agent starts a new engine; libraries ignore a second start on the bus. `sessions.session_start` is the same for a new and a saved session, and `sessions.transition_failed` says that one couldn't be opened.
- **Messages name who sends them.** Use `emit_as(from, target, body)` or `checked_emit_as` of `core.envelope`; `emit` with the sender `engine` is gone. If you listen by sender, look for `lead`, `lead-workflow`, `tool-validator`, the gate's name and `lua-executor`.
- **The terminal is part of `nefor` and runs no Lua.** `nefor-tui --script` is gone. The config sends it widgets and gets keys and clicks over a socket ([its README](wrapper/tui/README.md)). The chat, before in `lua/libs/chat`, is in `examples/nefor-agent/frontend/chat`. The terminal has the widgets and options that this chat uses: `anchored` takes the place of `align`, colors are `#rrggbb`, and animations, spacers and scrollbar styles are gone.
- **`plugins/openai-provider` and `plugins/chatgpt-provider` are `plugins/openai` and `plugins/chatgpt`**, Lua libraries that start their program themselves: `require("openai").start { base_url, model }` gives a client with `stream`, `ask` and `models`. The example’s `runtime.provider_actor.new(name, start, opts)` makes an actor of such a client, without `hooks`. `spawn_spec`, translators and `chat.auth.set` are gone. `chatgpt-provider login` works as before.
- **Tools are made with `libs.tool`.** Instead of `handler`, a tool has `prepare` (or `tool.nothing`) and `execute`, and for each policy an `approval` with `decide` and `describe`. A definition without one of them fails at the start.
- **A call of a tool has to state its `approval_policy`.** The gate asks the tool's source with `<source>.tool.prepare` before it sends `<source>.tool.invoke` ([its README](plugins/tool-gate/README.md)). For files the config decides in [the example’s file actor](examples/nefor-agent/runtime/files/init.lua).
- **The tool gate comes with its own Lua client.** Use `require("tool-gate").start { program = binary, on_message = receive }` from `plugins/tool-gate`. Its actor in the example, `runtime/gate.lua`, adds instruction files and the Git lookup.
- **`libs.tool-validator` only judges commands**, with `classify_command(policy, command)` and `classify_argv(policy, argv)`. `build` takes `classifier`, `classifier_args` for every policy, `command_fastpaths` and `submit`, which runs the classifier without holding up everything else. `auto_approve_tools` and `bash_fastpaths` are gone. A classifier that fails is an error, not a refusal.
- **`libs.agentic-loop` is gone.** The lead is a graph of the same small nodes as every other agent, `mag/lead.mag` of the example, with a node `user` for what the user says. `runtime/lead.lua` starts it. Turns are on the bus as `conversation.turn_started` and `conversation.turn_ended`, and workflows as in `nefor.lead_protocol`. To stop everything, send `chat.interrupt_all`; to change the mode, send the gate `tool-gate.set_mode`.
- **`libs.mag-workspace` has `run_dir`, `node_workspace`, `lead_workspace` and `ensure_project`** instead of `workspace_dir` and `init_workspace`, because each agent has a folder of its own. Files in the old folder are not moved.
- **nefor-pm is the plugin `plugins/nefor-pm`**, and `pm.install` is `require("nefor-pm").setup { { url, ref = "v1.0.0", build = ... } }`. `ref` is a tag, a commit or a branch. It clones and builds, and lets `require` find the Lua. `examples/02-doorman/plugins.lua` shows how a config gets it.
- `mock` takes the place of `mock-plugin`: a model that answers from a function, `mock.start { respond }`, in nefor's own Lua. It waits with `mock.sleep` instead of `nefor.sleep`.
- **`nefor.fs` has no `read_link`, `remove`, `symlink`, `sha256_file` and `sync_file` any more**, because nothing of ours used them. Take `os.remove`, and `nefor.engine.exec` with `readlink`, `ln -s` or `shasum -a 256`. A file from `nefor.fs.open_append` has `:sync(path)`.
- **`nefor.fs` says a failure like the rest of `nefor`:** `mkdir_p`, `remove_dir_all`, `write_file` and `create_file` return `true`, or `nil` and the reason, instead of `{ ok, error }`.
- `libs.generic-provider`, `libs.generic-tool`, `libs.cli`, `libs.output-persistence`, `libs.state-tracking` and `libs.chat-emitter` are gone, and `require("core")` with `core.ids`: require the file you need, such as `core.actor`.

### What breaks: MAG

- **MAG has a new syntax and [a repository of its own](https://github.com/amenocturne/mag)**, with its compiler, its `mag` program and a guide. Programs in the old Lisp syntax have to be written anew; [the workflow guide](plugins/mag/docs/workflows/README.md) shows how workflows look now.
- **What a workflow imports from nefor is split into modules** with a comment at each declaration: `nefor.contracts`, `workflow`, `shell`, `process`, `path`, `loop` and `agent`. `import nefor.{...}` gives the names that a workflow needs. Agents are told only of the modules the config lists in `public_modules` of `libs.mag-context`.
- **An agent is given a `Toolset {policy, tools}`** instead of a list of tools, so its tools and what it may do with them can't be mixed up.
- **The node that asked a person is gone**, and its `gate` template. What needs a question is asked before the workflow starts.
- **Commands are `nefor.shell.script` and `nefor.process.exec`**, with a timeout you name and a result that has the output, the error output and how it ended. They replace the Bash helpers. A command is over when its program ends, also when something it started with `&` goes on; give that a file to print to.
- **The config does the work of the nodes: models, tool calls and programs.** MAG runs no Lua any more and only moves values between them. Without actors like those in `examples/nefor-agent/nodes/`, no agent begins.
- `mag.modification_applied`, `mag.run_interrupted` and `mag.goodbye` are gone. Each node that is interrupted gets `graph.node.cancel` with the reason `interrupt`.
- **One worker per item.** A planner returns a `DynamicList<T>` as `{"items":[...]}`. `traverse` runs the approved worker separately for each item and collects the results in order. `context` gives the results to one agent ([example](plugins/mag/examples/dynamic-workflow.mag)). `delta` and the message `mag.apply` are gone.
- **A compiled program is `nefor.mag` version 6** with `actors`, `routes`, `messages`, `nodes`, `result` and `operations` in `program`. Earlier versions are refused, so a session saved earlier with a workflow in it may not open.
- **`repeat` replaces `retry_gate`.** It is the whole loop: `repeat(id, retries, body)` runs a `Node<S, Either<S, O>>` again with every `Left`, until a `Right` or for as many retries as `Option<Int>` says.
- **`branch` replaces `+++` and `choose`**, which only knew `Either`. `branch("next", [on("Passed", report), on("Failed", repair)])` takes any enum and needs a case for each constructor; `otherwise(node)` takes the rest. `wrap<T, O>(constructor)` puts a value into a constructor of an enum. `choose(id, left, right)` is `branch(id, [on("Left", left >>> wrap("Left")), on("Right", right >>> wrap("Right"))])`. `result_map_named` and `map_error_named` are gone too: write `node_named(id, result_map(...))`.
- **A workflow can choose its way by an exit code.** `by_exit_code<O>(id, [exit(0, "Passed")], "Failed")` after `script` or `exec` turns the result into an enum of yours. [The workflow guide](plugins/mag/docs/workflows/04.%20Development%20Workflows.md) has a workflow that works until its checks pass.
- **`Into` and `edge_into` are gone, and an edge no longer fills one half of a pair.** Pairs are made by `&&&` and lists by `sequence`, which always fill all their parts. An edge to one constructor of an enum goes to a port made with `input_alternative("name", node, "Constructor")`, for any enum and not only `Either`.
- **`nefor` has no edges and named ports any more.** A workflow connects its nodes with the operators, and `compile_graph(a >>> b)` ends it. `edge`, `subgraph`, ports, `compile_topology` and the nodes that an agent is made of are for a config with agents of its own kind, which takes them from the inside of the library, such as `nefor.graph.named` ([the workflow guide](plugins/mag/docs/workflows/07.%20Inside%20the%20Library.md)). `compile_topology` is `compile` of `nefor.artifact`.
- **A workflow has to take every value that its steps give.** If the edges that leave a step don't together take each constructor of its type, the workflow doesn't compile, and the error names the step and the constructors. Before, a run waited forever when such a value came. There is no way to ignore a constructor: map it to something with `branch`, or give the node a type without it.
- **An agent is made of small nodes that the graph connects**: `llm` asks the model, `agent_tools` runs its calls, `nudges` decides when the model hears something, `task` words the assignment and `check` looks at an answer that has a type. Each can be used alone, for loops of another shape ([the workflow guide](plugins/mag/docs/workflows/07.%20Inside%20the%20Library.md#the-nodes-of-an-agent)). `nefor.actors` is gone, with `AuthoredModel`, `ModelPorts`, `round_edge`, `worker_with_ports` and `nudges_until_completion`.
- **`nefor.agent.agent<I, O>(id, config)`** takes everything from its `AgentConfig {model, role, system, toolset, corrections, compaction}`. `model` is `Model.Profile("current")` or `Model.Fixed(...)`, so there is no function any more that finds the model. `role` names a prompt of the config, such as `"worker"`; before, the config added it to every agent.
- **An answer with a type is a file.** The agent writes it with `write_file` into its own folder, whole or by replacing a place in it, and hears what is wrong with it when it has finished. `write_output` and `submit_output` are gone. An agent with the policy `ReadOnly` can write there and nowhere else. `corrections` says how often it may correct it.
- **`AgentError` is `Failed(Failure)`, `Cancelled(Unit)` or `AnswerDoesNotFit(String)`**, and `Failure` has a `code` and a `message`. The text that the model had written before is no longer in it.
- **Double Esc or `/stop` ends the lead’s turn immediately**, even if a tool never answers. An interrupted tool may already have changed files. Workflows that have started keep running, even before `mag-apply` returns its receipt. A third Esc stops those workflows too.
- **A node of the config answers with a list:** `graph.node.done` has `outputs = { { wire = ..., value = ... } }` instead of `output`. The list can have several values, or none.
- **`nefor.host` is gone**, with the messages `mag.host.input`, `mag.host.outcome` and `mag.host.rejected` and the `host_binding` of `mag.execute`. A graph that has to hear something from outside while it runs has a node for it, which the config answers when there is something to hear, such as `user` of the example's lead.
- `mag.signal_node`, `graph.node.signal` and the `signals` of a node's declaration are gone, because no node took any.
- **MAG no longer says `mag.Unit` when a node has answered.** An edge that only orders two nodes makes `Unit` of the first one's answer.
- `mag.hello` and `mag.loaded` have no `factories`. `mag.hello` has the contracts of the node types, and both say what the nodes mean for whoever approves a workflow (`factory_approvals`).
- `params_overlay` of `mag.execute` is gone: a program runs as it was compiled.
- **Only an agent uses the workflow tools.** `mag-apply` and the others refuse a call from an actor of the config.
- MAG writes no file for each result any more; the session has them. `mag.run_result` and `mag.run_complete` lose `output_path` and `persisted`. A result too long for a model is written once, beside the long outputs of tools, and the text names the file.

### New

- **`nefor exec`** runs the agent without a screen. `--one-shot` ends with the answer and never reads stdin; without it, `exec` takes JSON lines from stdin. `--control-socket PATH` takes them from a socket.
- `nefor exec --json` prints events such as `ready`, `turn_finished` and `error`, and with `--screen` also what a terminal would show. One `turn_finished` covers all prompts answered together. Its `request_ids` array replaces `request_id` even for a single prompt. `-o FILE` saves the last answer, and is checked before the start.
- **`nefor resume`** and `/resume` open a saved session with its conversation; no tool and no workflow runs again. `sessions_folder` says where sessions are. `nefor exec resume` ends with an error when the config does not start the provider that the session used; `--model` chooses another.
- **Agents in workflows** can start workflows of their own. What such an agent answers while one still runs isn't its result: the results come back to it, and its last answer counts.
- **A workflow is approved as a whole**, before it starts, from what every node in it may do. If it is refused, the error lists the nodes. The same goes for agents that may only read: they can run commands that are known to only read.
- **The policy of an agent is enforced.** An agent with `ReadOnly` never gets more than what is safe, in no mode. In `safe`, a command that the classifier calls dangerous is refused now and not shown to you.
- **Each agent has its own folder for MAG files**, named after its place in the workflow, so no agent can change or run what another wrote. The lead keeps its folder for the whole session.
- **The sidebar** shows the workflows that run and those that ended, with foldable groups, the work of each node and a way to stop one or all.
- **What you send while the agent works** waits, `Esc` hands it over earlier, and `Esc Esc` gives it back. A workflow's result goes into the turn that runs.
- `/compact` keeps the whole conversation in the session. During a turn it waits until the turn is over, like another model or effort; the chat shows above the prompt what waits. With `compaction_policy`, a ChatGPT model does it by itself, also in an agent of a workflow. Going back to an earlier message brings back the conversation as it was there.
- `/usage` shows what is left of a ChatGPT plan, or what the session has cost with a provider that says so.
- **Web search and other web tools** come with ChatGPT for the agents that may use them. `plugins/chatgpt` can also make pictures (`generate_image`); the agent has no tool for that.
- Links in the chat open in the browser with a click, `Ctrl+O` shows what a tool got and gave, and `/raw N` its raw data.
- **The effort `none`** turns thinking off, in the settings, with `--effort` and with `/effort`. Without `reasoning_effort` in `config/settings.lua`, a service isn't told anything about thinking. A model that can't think, can't use tools or doesn't have the effort says so, with what to choose instead. Before, a model that can't use tools answered without them, and a ChatGPT model that doesn't sum up its reasoning lost the effort you chose.
- **`da` 0.3.0** judges commands, with rules for each policy and a small local model for commands it doesn't know.
- An agent without a tool for workflows is not told about MAG, which makes its prompt a lot shorter.
- When a model calls a tool it can't use, it is told which ones it has: ``unknown tool `bash`; available tools: read_file, mag-apply``.
- A turn ends with an error when the model has sent tool calls with invalid JSON five times in a row. `invalid_answers` in the `limits` of the settings is the number.
- **MAG programs can depend on the settings.** `mag.load` and `mag.build` take `inputs`, and a program reads one with `host_input("name", type_tag<Int>())`. The example passes on how often an agent may correct a typed answer (`answer_corrections` in `limits`) and whether agents compact.
- After five seconds of starting, the chat shows which programs nefor waits for, and `nefor exec` says it once on stderr. There is no deadline. Ctrl+C ends a start too.
- When a program that the agent needs stops, the terminal says which one, its exit code and its last lines, once the screen is gone. What programs write to stderr is in `logs/programs.log`.
- An error in a config's own Lua is logged and put on the bus as `actor.handler_failed`; the chat shows it and everything else goes on, and `nefor exec` ends at once with status 1. A tool call or a request to a model that the broken code was handling fails with the error, so nobody waits for it.
- Every opening of a session begins in `safe`, unless the command line says otherwise. Questions from before are not asked again.
- Messages of any size can be sent. A program that reads slowly is never cut off.
- `lua/meta/nefor.lua` describes all of the `nefor` table, and three examples show configs of different sizes: `room`, `doorman` and `nefor-agent`. `just run-example NAME` runs one from the checkout.

### Fixed

- After a compaction the model still gets its system prompt and still knows which skills the projects it works in have. Both were missing from its next requests.
- The prompt shows its cursor also behind a full row, at a space where a row wraps, and over a placeholder.
- A word too long for a row, such as a URL, wraps in the prompt wherever it stands; behind other words its end was cut off. In all texts, what follows such a word goes on in the same row.
- What you select in the prompt with Shift is highlighted, with its colors reversed.
- Text that you copy with the mouse has no extra spaces any more behind emoji and Chinese, Japanese or Korean characters.
- Plain text that wraps keeps its blank lines, for example in a message you sent or in the output of a command.
- In a list that is scrolled, a click, the wheel and a drag of the mouse find the widget that is seen under the pointer.
- The columns of a table with `⚠️` or another sign with an emoji form are straight.
- A list no longer jumps back when it is scrolled by one row, from its start or from its end.
- Formulas, footnotes, the addresses of pictures and other Markdown without a look of its own are shown as the model wrote them; they were left out. Quotes and dashes stay as they are too, so `--flag` is no longer drawn as `–flag`. A backslash is left out only before a character that Markdown would read otherwise, such as `*`, so `\(x\)`, `\[x\]` and `C:\{id}` keep theirs.
- Shift+Tab moves between the sidebar and the prompt, as Tab does.
- A letter written as several characters is drawn whole, such as the `й` in file names on macOS, which looked like `и`. In the prompt it is one letter for the cursor and for deleting, and so is an emoji such as `👩‍💻`. Such an emoji is drawn as its parts side by side, and one with a skin color in yellow, because terminals disagree on their width; what you copy is complete.
- `gpt-6` models on the ChatGPT provider think with the effort you choose; it was dropped before.
- `openai-provider` no longer crashes when a service refuses with a long error text whose cut falls inside a character, as in Russian or Chinese.
- With `NEFOR_DATA_DIR` set, `chatgpt-provider` keeps its installation id in that folder, beside the sign-in file. The old file in `$NEFOR_DATA_DIR/nefor/` can be deleted.
- The cost of a session with OpenRouter is the sum of the prices that OpenRouter reports. One answer without a price no longer makes it disappear for the rest of the session. With a key of your own at the upstream provider, what that one charges is counted too.
- An answer that breaks off is asked for again, with every provider. What you were reading stays on the screen until the new answer is there. If you stop it before that, or it fails for good, the model has the same text as you.
- No letters are lost that you type while the chat changes the input, such as right after `Tab`, when a popup closes, or while `/new` and `/resume` open a session.
- A session that is opened again gives back a prompt that the model hadn't read. It also shows what had been cut off: a workflow that ran, and a call that waited for you to allow it and so never ran.
- A session whose provider isn't started any more says so at once, and `/model` chooses another one. It waited for ever.
- ChatGPT: signing in, the list of models, quotas, typed answers, tool calls and pictures work more reliably. After an answer that broke off, the model goes on from what it had finished.

## v0.4.0

- Replaced the reasoner-graph execution path with the run-scoped MAG actor kernel and made MAG the only workflow execution path.
- Made MAG a domain-neutral, typed, namespaced language that lowers library-defined programs to generic artifacts.
- Moved reusable Lua mechanisms out of starter composition into `lua/libs`, leaving starter-owned policy, prompts, and wiring behind explicit extension seams.
- Added MAG shell/tool/provider factories, lifecycle and run observability, output persistence, human injection, cancellation, and a standalone `mag` compiler CLI.
- Added mag-first lead tools and migrated the starter CLI/TUI workflows and deterministic mocks to the kernel contract.
- Added pre-public compatibility/versioning policy and automatic stable tagging from the committed workspace version.

## v0.3.0

- Introduced autonomous permission modes and buffered follow-up input while the chat workflow is busy.
- Added workflow cycles and decoupled bash command reasoning from the scheduler.
- Required builder commits before finalization and avoided creating empty session logs.
- Fixed mock-provider spawn graphs and preserved built-in combinators during the transition.

## v0.2.4

- Preserved system prompts when provider chats are created.

## v0.2.3

- Added native chat compaction, including pending-state UI and preservation of summary items and lead chat identity.

## v0.2.2

- Added reasoning-effort selection.

## v0.2.1

- Removed the fixed timeout from live SSE response bodies.

## v0.2.0

- Added image-aware tools and chat input, exact file edits, bounded/compact read-only tool output, and shared SSE parsing.
- Hardened session replay, event boundaries, interrupted workflows, provider tool-result history, and TUI replay/layout behavior.
- Split local test entry points, added pre-commit/pre-push hooks and the pre-public semantic-version policy, and made chat integration tests deterministic under shared environment state.
- Added Nix flake and Home Manager packaging and version-aware package-manager installation.

## v0.1.3

- **`openai-provider --auth-header NAME`**: send the API key under a non-standard header instead of `Authorization: Bearer …`. Useful for gateways that gate on a custom header (proxies, internal LLM routers). Defaults to `Authorization` so existing setups stay byte-identical.
- **CI automation**: release workflow now auto-bumps `amenocturne/homebrew-tap`'s `Formula/nefor.rb` after each tag push, and supports manual triggers via Actions UI (`workflow_dispatch` with a `tag` input).

## v0.1.2

UX fixes for the chat surface, surfaced during v0.1.1 bring-up.

- **No model configured**: openai-provider's hardcoded `qwen2.5-coder:7b` default is gone — `--model` is now optional, and `chat.create` without one fails with `NoModelConfigured` instead of silently dispatching against a model the user may not have. The error propagates through to the transcript as a clear sentence.
- **Provider error formatting**: HTTP errors from the upstream (Ollama, OpenAI) parse the response JSON's `error.message` field if present so the transcript shows e.g. `Error: HTTP 404: model 'X' not found` instead of the raw JSON envelope.
- **chat.error closes the in-flight node**: agentic_workflow now translates `<provider>.chat.error` to `chat.message.append` (system) and sends a node-result-err to reasoner-graph; the `[thinking…]` spinner stops on chat-create failures (previously hung forever). System messages also clear pending state.
- **Mid-conversation model switch retargets the active chat**: `/model` (or the picker) propagates the active orchestrator chat_id; openai-provider's `model.set` retargets that chat alongside the default. The new model sees the prior turns of the same conversation.
- **Tool-interrupt preserves chat history shape**: when the user interrupts during a tool call, the cancelled tool gets `(tool was interrupted by the user)` as its `tool_result`; any unstarted tools after it get `(tool not run; previous tool call in this turn was interrupted)`. The next turn has a valid OpenAI history shape and the model sees the cancellation context.
- **Session-resume suppresses the tool-permission popup**: replayed `chat.tool.permission_request` envelopes used to open a fresh approval popup even though the original session already had a recorded decision. chat.lua now tracks replay-mode (set by the new `from_resume` flag on `sessions.session_start`) and silently drops permission requests during replay.

## v0.1.1

Hotfix for brew-installed plugin discovery.

- Engine resolves `NEFOR_PLUGIN_DIR` via three new fallbacks before XDG: `<exe>/../share/nefor/plugins` (Homebrew layout), `<exe-dir>` if it bundles `nefor-tui` (in-tree dev), and only then `$XDG_DATA_HOME/nefor/plugins`. The resolved value is set as `NEFOR_PLUGIN_DIR` in the env so `init.lua`'s `bin()` helper sees it without configuration.
- `examples/nefor-agent/init.lua` `bin()` no longer falls back to `<config_parent>/target/debug/<name>`; the engine now propagates the resolved plugin dir.
- `examples/nefor-agent/init.lua` omits `--model` from the openai-provider spawn command when `PROVIDER_MODEL = nil` (instead of emitting a dangling `--model` flag with no value).

## v0.1.0 — initial public release

First public release. Everything in this version is plumbing toward a working agent harness.

- Pure string-bus engine with NCP v0.1 implemented in Lua.
- Declarative TUI plugin (`nefor-tui`) with 15 layout primitives, reconciler, line-diff renderer, and embedded Lua VM.
- OpenAI-compatible HTTP provider (`openai-provider`) targeting any OAI-shape endpoint (Ollama by default).
- Typed reasoner-graph scheduler (`reasoner-graph`) with cycles, per-firing lifecycle, fanout combinators.
- Tool-gate plugin with permission gating + `basic-tools` (`read_file` / `write_file` / `bash`).
- Generic provider/tool type-registry hubs for graph composition.
- Combinator algebra crate plus the corresponding NCP plugin.
- Lua starter config: chat surface composition, agentic workflow, session persistence, `agentic-cli` headless mode.
- XDG-style path resolution: `NEFOR_CONFIG_DIR`, `NEFOR_DATA_DIR`, `NEFOR_PLUGIN_DIR` (CLI flags `--config`, `--data-dir`, `--plugin-dir`).
- Homebrew install via `amenocturne/homebrew-tap`.
