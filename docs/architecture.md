# Architecture

nefor runs as a small engine plus user-owned Lua composition. The shipped example agent layers MAG, providers, tools, approvals, sessions, and interfaces on top of that substrate; those choices are replaceable composition, not engine behavior.

| Layer                         | What it owns                                                                                                                                                                                                                                                         | What it avoids                                                                                                                                                                                              |
| ----------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Engine / bus                  | Running the commands it is given, carrying their lines, keeping one ordered in-memory bus (batch publish and positioned reads), and reporting process output, exits and transport faults to the client that started each process.                                    | Parsing the lines it carries, owning sessions or selecting their root, writing session jsonl, discovering plugin directories/inventory, deciding when a process or the runtime stops, or owning TLS policy. |
| Plugins                       | Self-contained capabilities over stdin/stdout: providers, tool capabilities, MAG runtime, registries, test actors. Provider plugins own HTTPS policy and construct clients through `nefor-provider-toolkit`, which adds native system roots to bundled WebPKI roots. | Cross-plugin policy or hard-coded knowledge of how another plugin is used.                                                                                                                                  |
| Lua composition and libraries | The actors that own plugins (their readiness and what reaches the bus), explicit plugin commands and distribution resolution, actor spawning, sessions and their root, lifecycle/shutdown policy, approvals, UI reducers, CLI/TUI surfaces.                          | Heavy provider/tool implementation that belongs in a process plugin.                                                                                                                                        |
| MAG                           | Pure namespaced evaluation; libraries define ordinary typed graph data, validation, and lowering into a generic `Artifact`. Nefor's library/runtime boundary uses immutable inline `nefor.mag` v4 program and delta envelopes.                                       | Knowing actors, factories, shell, sinks, or Nefor wire types; those live in libraries and runtime contracts. The runtime retains no artifact cache or callable compiler environment.                        |

At the MAG protocol boundary, `mag.execute` accepts only a version-4 program
envelope and `mag.apply` accepts only a version-4 delta envelope. Only
capability actors are runtime definitions: they own opaque IDs, factories,
messages, construction, firing, and lifecycle. Fixed combinators are anonymous
compile-time boundary and route transforms (`Unit`, `Project`, `Pack`, `Unpack`,
`Assemble`, and `EmptyList`). Routes and initial/template messages carry their
ordered transforms; `result.from` is a `StoredBoundary` and observes the
selected actor outputs directly, without a synthetic output actor. Programs may
carry the single closed `InstantiateDeltaTemplate` operation with its five
expression forms; raw modifications, a general runtime expression language,
and post-compilation function application are not part of version 4.

## Stopping and process groups

The engine exits on an explicit exit command or when its initial command
terminates. An ordinary process exiting does not end the engine. A client
can close a process’s stdin with `child:close()`. The engine never
kills a process for being slow, quiet or loud. Each command leads a separate
process group. Terminal Ctrl-C normally reaches the wrapper.

The wrapper stops its engine on SIGINT, SIGTERM and SIGHUP. If the wrapper is
killed with SIGKILL, the engine isn't told: the config sees the private channel
close and decides what to do. The example config exits; a config that doesn't
use the channel keeps running.

Basic Tools and git-worktree each keep the
process groups of its unreaped jobs. Cancelling a job kills that job's group.
When the process quits, including at EOF on its stdin, it kills the groups it
still holds before reaping their leaders, then exits; a group is forgotten once
its leader is reaped. Killing the engine closes every pipe it holds, so each
direct child sees EOF and cleans up the same way. A child that ignores EOF keeps
running until it is killed. Deliberately detached jobs, and SIGKILL of the
process that started a job, are outside this.

The example composition keeps package installation outside the running
session: inside the executor nefor-pm only finds installed
packages, and a missing one stops startup
([installation](../examples/nefor-agent/docs/installation.md#compatibility)).
The engine knows nothing about which classifier the config uses. Each judgment
runs the classifier the config names through `nefor.spawn`
(`lua/libs/tool-validator/local-process.lua`) with the command lines on stdin;
its exit status is the verdict (0 approves, 1 defers, 2 denies), the caller's
timeout kills it, and cancelling one judgment kills only that job.
Classification is not replayed or journaled.

## Lua bus payload decoding

Bus consumers use `core.json_decode.owned(payload)` when they need an owned JSON
value. Like `nefor.json.decode`, it returns `nil` and an error for invalid JSON;
JSON `null` is a value of its own. The helper retains only the most recently
decoded payload and copies its JSON-shaped tables for each caller, preserving
array identity and nulls. Large immutable strings are shared instead of
repeatedly parsed and allocated by adjacent consumers. A different payload
replaces the cache; this is not a session-history cache. Consumers may mutate their returned tables without
changing another consumer's view. Raw bus entries, prefix catch-up ordering,
targeting, and persistence remain unchanged.

### Image occurrences in conversation history

For a routed file-image tool, the correlated action result carries the image
bytes on the bus. The tool result and accepted conversation fact carry an
occurrence reference instead. For directly appended image facts, the append
carries the bytes and the recorded event identifies that append occurrence.
Only the recorded event, with the manager's accepted sequence, changes
conversation state. Each history fold resolves the image from the preceding
bus row; older recorded events with inline bytes are still readable. Display
projections carry metadata, while model requests use the full image from the
folded state. Saved-session validation checks references before the composition
passes any rows to actors.

## MAG authoring and runtime protocol ownership

The `nefor` facade is an explicit authoring allowlist over the public modules.
Low-level graph editing, factory parameters, tool wires, template machinery, and
normalization records remain available through their private modules, not the
facade. Application
inputs and review vocabulary are local nominal types; no library `Task` or
`Text` shape controls entry adaptation or display. Source previews preserve
compiler evidence, and generic records render as structured values.

A model that authors MAG sees only the modules its configuration declares
public. `libs.mag-context` takes the composition’s `reasoner_intro` text, placed
after the authored system prompt and before the guides. It also takes
`public_modules`, an ordered list of MAG source
paths: a plain path is embedded verbatim in the `# MAG references` part of the
prompt, and `{ path = ..., embed = false }` is listed with its path only, to be
read when a task needs it. Each path must be a `.mag` or `.magl` file inside
exactly one of the configured `module_roots`, which gives it the import name
the compiler resolves; anything else fails at startup. Modules that are not
listed stay importable but are never named in the prompt, so "private" means
"not shown", not a language visibility rule. Put what authors write against,
with a description comment next to each type and function, in a public module,
and keep resolution tables, wiring, and lowering in modules beside it.

Nefor's own library follows the same cut. Its public modules hold the real
declarations authors write against: `nefor.contracts` (the data agents and
commands exchange), `nefor.workflow` (nodes, combinators, the Result channel),
`nefor.shell`, `nefor.process`, `nefor.path`, `nefor.worktree`,
`nefor.collections`, `nefor.retry`, and `nefor.actors` (agent
construction for a configuration's agent module). The `nefor` facade only
re-exports their names for `import nefor.{...}`. Graph construction, lowering,
and actor wiring are private: `nefor.graph`, `nefor.node`, `nefor.result`,
`nefor.dynamic`, `nefor.artifact`, `nefor.mag`, `nefor.llm` (the actors behind
an agent), `nefor.capability` (single-actor nodes, factory identities and
parameter records), `nefor.wire` (tool-call values and runtime records),
`nefor.timeout`, and `nefor.toolsets`. Imports only point downwards: a private
module may import a public module that declares types only
(`nefor.contracts`), and never one that declares functions, so a private
builder that carries an authored type takes it as a type argument. A type's
nominal identity includes its defining module, so moving a declaration renames
the type for the kernel as well; `Node` and `DynamicList` stay declared in
their private modules and are opaque aliases in the public ones.

Toolset contents are shown from the configuration's own manifest, the
`nefor/toolsets.json` its MAG bindings and tool policy already read.
`libs.mag-context` takes `toolsets = { manifest = <path>, names = { { key,
name }, ... } }`: the configuration supplies only the MAG expression an author
writes for each manifest key, and the tool names are rendered from the file.

`nefor.contracts.ProviderInput` and `TextAnswer` are deliberately different:
their exact nominal identities select provider-context input and terminal-text
output codecs. Failure and process-result contracts describe runtime facts.
Tool authorization belongs to tool-gate/tool-validator, and prelaunch
write-plan review belongs to lead-workflow. These are independent boundaries.

## Tool approval

An agent is given one `Toolset {policy, tools}` (`nefor.contracts`): the tools
it may call and its `ToolApprovalPolicy` are one value, so the two cannot be
paired wrongly, and that policy is the only statement of what the agent may
do. The policy is one ordered sum type, `ReadOnly < Default`;
`lua/nefor/tool_approval.lua` repeats the order once for Lua (a test keeps the
two in step) and is the only place Lua compares policies. A configuration's
toolsets manifest (`nefor/toolsets.json`) states each toolset's policy with
its tools, `{"read_only": {"policy": "ReadOnly", "tools": [...]}}`; a toolset
without a policy, with an unknown policy, or with another key does not load,
in MAG (`nefor.toolsets`) or in the prompt context (`libs.mag-context`, which
renders each toolset with its policy). The same file names the tool that starts
workflows, `"starts_workflows": "mag-apply"`, or `null`: an agent whose toolset
has that tool receives the results of the workflows it starts and is not done
while one runs. Agent lowering puts the toolset's
tools and policy on the agent's model and `run-tool` actors; `run-tool` sends
the policy's name as `approval_policy` with every tool call. The wire names a
policy, never the mechanism that classifies commands.

A public worker is an ordinary MAG subgraph. The typed task projection enters
an inbox, the model's calls go to stock tools, and ordered tool feedback goes
back to the model through that same inbox. The example config's `nodes/nudges.lua`
actor keeps each inbox's queues by run and node. It returns one decision per
firing. The graph projects the answer and next model input separately, so a
queued prompt and the previous answer can leave together. Projected prompts
carry the ordered messages in the decision itself. A completion-driven inbox
returns only the next model input or a decision to hold it.

A worker is done when it answers without tool calls and none of the workflows
it started is still running. Until then its answer is not published: it waits,
and each workflow's result, matched to the call that started it, begins another
turn. If a person or child nudges an active worker before publication, the inbox can
release a continuation instead of publishing that candidate. A submitted
DynamicList is one candidate, including its completion marker. Completion-driven
streaming remains a separate composition. The example agent lead instead hosts one graph across turns, with typed host input and turn outcomes.

Nothing here is implied. Every owner below either defines its part or the
missing part is an error that names it: there is no default policy, no
default decision, and no configured setting that stands in for a tool.

The chain for a tool call is always the same: the model calls a tool, the gate
decides, and the tool executes or the model receives an error saying why it did
not. Nothing executes before the decision. Three owners take part:

- **The tool says what a call means.** Every tool defines `prepare` and
  `execute`, and an `approval` entry for every policy: `decide`, which is
  `safe`, `{ "unsure", reason }`, `{ "denied", reason }` or a function of the
  call's arguments returning one of them, and `describe`, text for an agent
  with that policy. A tool with no prepare step or nothing to add writes the
  one explicit value `tool.nothing`. A definition that leaves any of this out
  fails when the tool is defined (`libs.tool`), and a decision function that
  returns no valid decision ends the call with an error. Where a
  configuration chooses what one of Nefor's tools means for a `Default`
  caller, it passes that choice where it builds the tool: `decide_write` to
  `basic_actor_spec`, `decide_create` and `decide_open` to
  `libs.git-worktree`'s `review`.
- **The gate decides** (`plugins/tool-gate/src/policy.rs`). A call must state
  its `approval_policy`. The gate asks the tool's source with
  `<source>.tool.prepare`; the source validates the arguments, runs `prepare`,
  then the decision, and answers `tool.prepared`. The gate applies one table
  to the caller's policy, the permission mode and that assessment, policy
  first:

  | assessment | ReadOnly (every mode) | Default, safe | Default, auto | Default, yolo |
  | ---------- | --------------------- | ------------- | ------------- | ------------- |
  | safe       | run                   | run           | run           | run           |
  | unsure     | deny                  | ask the user  | deny          | run           |
  | denied     | deny                  | deny          | deny          | run           |

  The table is in the Rust gate because deciding whether a call may execute is
  what the gate is for, and it alone holds the mode, the registry and every
  call in flight; it stays ignorant of what any tool does. A call without a
  policy, an answer without a decision, an unknown decision, or `unsure` /
  `denied` without a reason is an error for the call. The gate's only
  configured setting is `--deny <tool>`, an explicit restriction. After the
  decision it sends `<source>.tool.invoke` under the same id, or asks with
  `chat.tool.permission_request`, or answers the caller with an error and
  tells the source to drop the prepared call. It forwards the caller's policy
  on both requests.

- **Command classification** is `libs.tool-validator`'s
  `classify_command(policy, command)`: one classifier executable, exit status
  0 approve, 1 defer, 2 deny, with the flags for every policy given
  explicitly by the configuration (the example agent's are in
  `examples/nefor-agent/config/classifier.lua`). `shell.script` decides
  from it; `process.exec` writes its argument vector as the equivalent POSIX
  command with every element single-quoted (`nefor.shell`) and decides from
  the same function. A classifier that cannot be run, or that exits with any
  other status, gives no decision: the call ends with an error saying
  classification failed, never with a policy answer. The validator's actor only forwards the
  gate's question to the chat surface.

A workflow is the unit of approval. `mag-apply`'s `prepare` writes the file,
its decision function compiles it and folds over every node the kernel would
spawn (`libs.mag-workspace`'s `fold_nodes(decoded, initial, f)`, which also
visits the templates of dynamic workflows), and `execute` runs exactly the
artifact that was assessed. What a kind of node means is declared by the
kernel factory that defines it (`declaration.approval`, checked when the
factory is registered and published as `factory_approvals` on `mag.hello` and
`mag.loaded`; see `plugins/mag/lua/mag-kernel/node-approval.lua`): a fixed
decision per policy for routing, model and waiting nodes; for
a command or worktree node, the tool that owns its capability, the params
that are its arguments, and what each param means when a dynamic workflow
binds it at run time; for an agent's `run-tool` node, that a policy wider
than the applying agent's is a denial. A capability node therefore means what
the tool with the same capability says. Denied dominates unsure, which
dominates safe, and every node that is not safe is listed in the error. A
kind of node the runtime did not describe, a capability with no configured review, or a
node that cannot be assessed is an error naming the node, not a result. The
result goes through the table like any other tool's. This holds for every
`mag-apply`, including one made by an agent inside another workflow.

Once a reviewed workflow runs, MAG sends each shell, process and worktree
step to the config actor its node declaration names (`run.send` in
`nodes/declarations.json`). That actor, `nodes/actions.lua` in the example,
sends `action.request` to the actions actor with the run's invocation and
answers MAG with one typed result. The steps have no second approval and no
tool registration. Model tool calls still state the agent's policy and use
the gate. Runs start in two places only: `mag-apply`'s
`execute`, after the gate's decision, and the agentic loop, which starts the
lead's turn program. That program is authored by the configuration, not
applied by a model, so it does not go through the gate and its nodes are
treated like those of an approved run; the lead's own tool calls carry the
lead's policy like any agent's.

Per-policy description text is appended in one place: the provider compositor
(`lua/libs/compositors/provider.lua`), where one request's tools meet the
agent's policy (`libs.tool`'s `request_tool_specs`). Every provider request
names its agent's policy; the text travels in the gate's registry beside the
description, and the compositor hands the provider a request definition with
it appended.

Authored `Timeout` units normalize once in `nefor.timeout`, shared by process
and shell constructors. The library owns positivity and unit factors; MAG's
general-purpose integer operations provide checked signed-i64 multiplication.
Node construction rejects invalid durations before runtime. Lua validates the
normalized record at the artifact boundary; external process/shell tools still
accept their optional-millisecond wire format, not MAG constructor envelopes.

## The decoupling rule

A plugin capability and the logic that uses it are separate concerns. Adding a new workflow or policy should normally touch Lua composition, Lua libraries, or MAG programs, not provider/tool plugin internals.

Bash-tool test: a plugin should feel like a self-contained utility you could run from a shell, then compose elsewhere. If code names neighboring plugins, rewrites their event shapes, or decides global policy, it is glue; put it in Lua.

## Lua module hosting

The executor permits ordinary Lua 5.4 native module loading through `require`
and `package.loadlib`, with the ordinary Lua standard libraries available.
Configuration and loaded native modules belong to the same trusted local system.
The composition owns `package.path`, `package.cpath`, dependency declarations,
and installation. The engine has no package-manager interface or knowledge of
individual Lua libraries. Native modules must target the host's Lua ABI and
platform; their build and distribution remain outside the engine. On the supported
macOS and Linux targets, the executor exports its embedded Lua symbols so
native modules resolve the host runtime rather than bringing a second Lua VM.
Pure Lua modules need only a composition-selected `package.path`; native modules
also need a compatible binary in `package.cpath`. The debug library is available as part of the trusted Lua runtime; external
modules may use its introspection facilities.

### Synchronous command execution

`nefor.engine.exec(argv, opts?)` runs an argument vector directly (no shell)
and waits for it to finish. `opts.cwd` sets only the child's working directory,
`opts.env` overrides entries in its inherited environment, and `opts.stdin`
is sent as bytes before closing stdin. With no input, stdin is closed to input
from the parent. With no `cwd`, the child inherits the working directory.

The call returns `value, err`. A completed command returns a table with raw Lua
strings `stdout` and `stderr`, and either its actual exit `code` or, on Unix, the
terminating `signal`. Exit zero returns `nil` for `err`; nonzero or signal
termination returns the same result alongside a diagnostic string with status
and output. Failure to launch or collect output returns `nil` and a diagnostic
string, never a fabricated exit code.

## Example agent packages

The example checks `nefor.engine.release_version` against its declared
release before loading packages. It does not compare the package pin with
checkout HEAD. With `NEFOR_DEV_DIR` set, the example loads the local checkout.
Otherwise it uses the installed config’s pin.
In the pinned case it clones nefor-pm if missing and loads one nefor package
(Lua, plugin executables and MAG) plus `da`. Builds are declared in the example agent's
`config/packages.lua`. Nothing updates on startup and no lockfile is written.
`nefor --prepare-packages` uses the same path but exits before actors start.
Clone and build progress goes to stderr; cached packages and local checkouts are quiet.

[`nefor-pm`](../lua/nefor-pm/README.md) is an ordinary Lua library in this
repository; the example bootstraps it the way lazy.nvim is bootstrapped.

## What belongs in Lua

Lua owns behavior that is composition-specific or bus-aware:

- Handing each process's stdout lines to the actor that spawned it (`lua/core/actor.lua`).
- Talking to plugins that speak their own protocol. Such a plugin is a plain program that knows nothing about nefor; inside this repository the convention is one JSON object per line, with `{"ready":true}` once it can take work. Its owning actor translates between the bus and the plugin and decides when to announce it on the bus (`lua/libs/json-lines-plugin`; git-worktree and basic-tools are such plugins, through `libs.compositors.tools.git_worktree_actor_spec` and `capability_tools_spec`, and so are MAG, through the example's `nodes/mag_process.lua`, and tool-gate, through `libs.compositors.tools.gate_spec`; each of these two is handed every bus message with its sender, and its actor publishes each body it writes; chatgpt-provider and mock-plugin take the same `{from, body}` lines through `libs.compositors.translated-provider.json_lines`). A line whose handling raises is logged and skipped without failing the rest of its batch; when it carries an `id`, the owner answers that call with an error, and otherwise the error is raised again after the batch.
- Actor spawning and dispatch wiring (`examples/nefor-agent/actors.lua` and `init.lua`, `lua/core/actor.lua`).
- Session root selection, persistence, replacement, and saved-row reconstruction (`examples/nefor-agent/init.lua`, `lua/libs/sessions`). Rust remains session-blind; the example agent defaults the root to `$NEFOR_DATA_DIR/sessions` and permits `NEFOR_SESSIONS_DIR` to replace it.
- Command classification and whole-workflow assessment (`lua/libs/tool-validator`, `lua/libs/lead-workflow`); see [Tool approval](#tool-approval) for who decides what.
- Tool construction (`lua/libs/tool`). Plugins provide capabilities; tools — name, description, closed parameter schema, display contract, argument validation, `prepare` and `execute`, and what a call means under every approval policy — are built only in Lua with `libs.tool`. A Rust-backed tool is a Lua tool whose `execute` sends a capability request (`libs.compositors.tools.capability_tools_spec` wraps the basic file tools); a pure-Lua tool's `execute` does the work. Every schema is closed and validated by the tool's source before either function runs, so arguments a gate approval replaces are validated too. A tool with an argument rule that deserves plain words adds `validate(args)`, checked with the schema and worded in the same style (the MAG source tools use it for their `file` name). Validation is not tool-gate's job: the gate only decides whether an invocation may execute. A call naming a tool its caller cannot use — one that does not exist, or one outside the invocation's `allowlist` — gets one answer in the same style, ``unknown tool `x`; available tools: a, b``, listing what that caller's model was offered in the order it was offered. The gate words it, because it alone holds both the registry and the invocation's allowlist; a MAG agent's run-tool actor forwards the call with its allowlist and the request-local tool names its provider actor added, and never judges the name itself.
- Provider/tool adapters and interface reducers. The ChatGPT adapter defines its six web reads with `libs.tool` as ordinary routed tools; the provider process executes them through a standalone `/alpha/search` client sharing its Responses HTTP/auth boundary, while Lua and the tool gate retain routing and permission policy. The adapter accepts private web traffic only from the selected gate, Rust revalidates invocation provenance before HTTP, each run-tool shares its companion LLM's conversation identity, and oversized results use the gate's generic retrievable output dump rather than a web-specific persistence path.
- The example frontend actor translates bus observations and generic terminal events into a chat model, then sends widget trees, text appends, and display commands over the private channel. The native TUI only reconciles, lays out and draws widgets, processes local editing and hit tests, and reports input. Selection-copy and link activation policy stay in the config. See [the TUI protocol](../plugins/nefor-tui/README.md).
- `nefor` links the renderer as a library. It keeps one terminal open across engine replacements. In `exec`, the same frontend actor streams projections over the private channel. The wrapper prints them as JSON lines or prints completed lead answers as text. It never reconstructs a transcript.
- Chat event/key sequencing in the example's `frontend/chat/controller.lua`: one reducer whose key bindings are entries that also generate the help popup; the example's slash commands handle prompt submission. Another config writes its own frontend and builds descriptions directly with `libs.tui.primitives`.
- Model providers. A provider plugin is a Lua library that starts its own program and offers what the service offers: `plugins/openai` gives a client with `stream`, `ask` and `models`, and knows nothing of the bus or the agent. `lua/libs/compositors/provider.lua` makes an actor of the agent out of such a client: which conversation a request names, which tools, what it cost, when to compact. ChatGPT and the mock have no such plugin yet; `lua/libs/compositors/translated-provider.lua` makes a client out of their process and its translator.
- MAG submission/control and workspace management.
- The tools node reserves an ordered result slot for every call. The example agent explicitly enables ordered file approval for `read_file`, `read_image`, and `write_file` when the gate's advertised owner is the configured basic-tools source. A different owner of the same name stays on the legacy route. The gate requests assessment from the selected source. The serial gate applies the existing approval table and orders its terminal decision against cancellation. It does not invoke those file tools. MAG holds the one-shot continuation until the verdict (or authority loss), without retaining the graph. If cancel wins, nothing runs. If allow wins, the basic-tools source revalidates the effective arguments and sends the same `action.request` as before, even after result detachment. Cancelling after dispatch detaches the result subscriber without trying to roll back the file effect. Other tools still use the existing gate dispatch path. The example agent delivers engine gate and backend loss to MAG on the same ordered ingress as verdicts and results. Backend loss closes unresolved file approvals; actions still settle already-accepted native work. The result payload and conversation settlement contracts are unchanged.
- The basic file tools declare their required permission and a decision function in one record. Their source sends the same `action.request` contract that MAG nodes use. One Lua actions actor validates and correlates all native dispatch to the separate basic-tools and git-worktree processes. Cancelling a file or Git action detaches the caller, not the native operation; process cancellation reaches the backend. Late replies to detached work are ignored. Action messages are live transport, not session history. Startup waits for both native backend hellos, not workflow tool names. Worktree nodes still require an explicit repository, path, and branch, and callers supply each command's cwd.

  - Action request and cancel IDs are scoped to the envelope sender. An outstanding request cannot be replaced. The caller can reuse its ID after settlement or cancellation, but each native invocation uses a fresh private ID. Routed tools also use fresh action IDs so queued replies cannot cross tool-call generations.
  - Raw action subscribers keep saved-row reconstruction separate from live commands: only the live handler executes actions. The basic-tools actor advertises its tools to the gate once both the gate and the plugin are ready. Engine-reported transport failure, delivery loss, or process exit closes a backend to further actions and fails its waiters without claiming rollback.

- Repository instruction discovery and ordinary skill loading (`lua/libs/instruction-files`, `lua/libs/read-only-tools`). Discovery reports AGENTS.md/CLAUDE.md paths; `read_file` loads their contents. Configurations select skill loaders and custom read tools explicitly. Directory/search commands and Python analysis use the configured process capabilities; internal filesystem primitives remain independent of the callable tool catalog.
- Process lifecycle and shutdown policy. A process's final stdout reaches Lua before its exit, which arrives at `on_exit(code)`; composition decides what an exit means. The example config stops on an unexpected exit or a stop request (`runtime/shutdown.lua`): it cancels turns and runs, closes the graph host's stdin and then its dependencies', waits for their exits, seals the journal with `sessions.finish_after_flush`, and calls `nefor.engine.exit(code)`. Any timeout is the config's. The CLI exits 130 after the wrapper's interrupt; the TUI quits on a second Ctrl-C.

Pure reusable mechanisms live under `lua/core` or `lua/libs`; example opinions and concrete wiring live under `examples/nefor-agent`.

### Conversation authority and turn orchestration

The example deliberately separates durable meaning from transient execution:

- `lua/libs/conversation-manager` is the canonical authority for recorded conversation facts. It validates and sequences those facts, derives provider-neutral projections for the TUI/CLI, and supplies the conversation context used to create model calls. Its `read_old` handler rebuilds state from saved rows without publishing them; consumers do not infer a second transcript from provider or workflow traffic.
- `lua/libs/agentic-loop` hosts the example agent’s persistent lead MAG graph. A graph run is reused across turns; each turn has a separate identity and starts with canonical context from conversation-manager. The loop queues input and coordinates admission, steering, cancellation and compaction. These are live process state, not a competing conversation record. Opening a conversation creates a fresh graph; saved-state reconstruction never reissues an interrupted model request or tool call.

This split keeps saved conversation facts authoritative without making the conversation manager responsible for live workflow scheduling. Surface reducers render conversation-manager projections and separately observe transient workflow state.

What waits for the lead, prompts and workflow results alike, is one list in the order it came. A turn begins with all of it, as one message per run of neighbours from the same source; each message has an ID that the conversation records it with, and a result is marked as one, so the model's context tells it from the person's words. A prompt that comes during a turn waits for the next one. A result goes into the turn that runs, and takes along everything that waits with it, so the order holds.

A message is the turn's only once the conversation has recorded it. Until then it can come back to the front of the list: when MAG refuses it, or when the turn ends first. A prompt that began a turn fails with it, but a result never does, because its work is done; if a turn that began with results ends before recording them, they wait for the person's next prompt. A stop pauses the list in the same way and keeps the results. A turn is over when MAG has reported its end and the conversation has recorded it, in either order. If MAG is first, the loop asks the conversation manager a question: the manager reads the log in order, so with its answer the loop has seen everything recorded before it, also for a turn that was cancelled before it began and recorded nothing. A request ends when it has a result and neither the list, a turn nor a workflow works on it any more. The list is not kept over a restart. Nested results go to the agent that started the workflow, never to the lead.

A position in a conversation is the ID of the message there, and `""` is the place before the first one. A message follows the one that was at the head when it started, so the order of the recorded facts gives every message its parent. A rewind only moves the head: a later submission starts another branch from it, and prior branches remain immutable canonical facts. Facts that depend on the branch (compactions, notices, usage) record the position they were made at. Files saved by 0.4 and before wrote a position as a list of child numbers from the start; `read_positions` in `lua/libs/conversation-manager/domain.lua` reads those. Public conversation and provider projections contain only messages on the current head's ancestry. A rewind request names the conversation, message ID, and expected head. The manager checks the message against its own copy and records it as the target. Its sequenced delta marks the branch change; consumers project the branch from the canonical facts already delivered to them, through saved-row reconstruction or live delivery. No transcript is sent for rewind. A pending rewind edit is itself canonical state until the replacement user message starts, so saved-row reconstruction restores the exact draft. A compaction applies only while the position it was made at is on the current branch.

Structured message content remains the canonical stored value. A producer that owns the corresponding human-authored text may record it as validated `authored_prompt` metadata on the message start. Conversation-manager preserves both forms and owns their projection: provider context, transcript display, rewind selection, and restored drafts receive the authored text, while generic structured records retain JSON display fallback.

A config whose providers can't be used at once may give the loop `resolve_provider_readiness = function(provider) ... end`. The resolver returns `{ status = "pending" }`, `{ status = "ready" }`, or `{ status = "failed", message = ... }` for the selected provider. Composition calls `agentic_loop.provider_readiness_changed(provider)` after changing that state. Accepted inputs remain queued while pending, terminal initialization failure settles them without invoking a provider, and the strict model snapshot is captured only at actual run admission. Cancellation/reset removes waiting input rather than retaining it in a readiness callback. Static compositions without a dynamic readiness resolver retain immediate snapshot admission. This barrier is distinct from process liveness below.

The session library reads and validates a saved journal into rows for the
composition. `core.actor.install` gives those rows to each actor that supplies
`read_old(rows, saved_count)`, followed by the bus prefix visible at that
actor's subscription cut. The callback runs once before later appends reach
`receive_msg`; `saved_count` marks how many initial rows came from the journal.
It rebuilds only that actor's local state. Saved rows are not published to the
engine bus or sent to plugins, and actors that need no old state omit
`read_old`.

A successful fresh or saved-session opening produces the same live
`sessions.session_start` event. A refused opening produces
`sessions.transition_failed`. Neither message identifies the opening as a
resume; the components reconstruct any required state from rows and apply
opening behavior from these ordinary messages. The example's gate receives
its selected session explicitly from the startup configuration, rather than
inferring it from a journal row.

Conversation-manager and provider history rebuild their own image/evidence
state from saved rows in `read_old`; live evidence continues through
`receive_msg`. The separate paths preserve saved producer provenance and keep
saved evidence distinct from evidence observed in the current run.

The supervised example starts a fresh engine when switching sessions. Both
the TUI and the CLI use validated saved rows to reconstruct actor state in the
replacement process; those rows remain outside its bus and do not re-execute
work.

Prompt-bearing frontends use `libs.startup-readiness` as a live-process barrier. A composition supplies `required_provider` as a function over the agentic loop's acknowledged model snapshot. Only a live `<provider>.hello` establishes provider liveness; a saved copy cannot release startup, and restored `chat.model.set_ack` events describe selection rather than readiness. It has no deadline, because macOS can hold a program for a while the first time it runs. When the wait takes long, `on_waiting` hears which programs are missing; the example shows them in the chat, and `nefor exec` writes one line to stderr. A program that exits is reported by its `on_exit`.

Continuation settlement deltas describe exchange identity and status, not the raw settlement body. Text-bearing tool messages expose the shared-budget render only once it is final. Image tool messages in completion and release deltas carry media type but no image content; the provider reads the original image from local canonical context.

For a single model-facing tool result, send `conversation.tool_result.request` with `request_id`, the actual `conversation_id`, and `tool_call_id`. The manager echoes the IDs on `conversation.tool_result.reply` with either `text` (including any truncation marker) or `error.code`. If the successful settlement carries an advertised full-output path, the live lookup checks only that path for existence; it can return `full_tool_output_unavailable = true` alongside the unchanged `text`. This does not read the file contents or distinguish missing from inaccessible, and neither saved-row reconstruction nor provider context checks the path. The lookup reads the current history branch independently of the compaction cutoff and waits for no future facts: a missing, ambiguous, unsettled, or non-text result is an immediate error. The raw session bus log can contain the lookup and reply, including the availability flag. They are not canonical facts, and saved-row reconstruction does not restore that flag: another live lookup checks the advertised path again. The example agent sets `inspector_result_timeout_ms` to 5000; it can be overridden in `config/local.lua`. Recorded conversation facts, not lookup replies, rebuild canonical history from saved rows.

Tool exchanges may carry optional `completion_delivery` metadata. The lead workflow assigns `sync` when a delayed MAG invocation settles through its original tool exchange, or `async` when that exchange settles with the grace acknowledgment and completion reaches the owner later. The MAG tool boundary preserves the value into the canonical tool-result fact; conversation-manager validates the closed representation and projects it unchanged. The TUI renders it directly rather than interpreting serialized tool output. Older canonical facts without the field remain valid and render without a delivery label.

#### Transcript disposition

Not every recorded message is conversation. A message fact carries an explicit
`visibility`: `transcript` (the default — ordinary conversation) or
`diagnostic` (model context that no surface renders as conversation). The
conversation manager validates it, keeps both dispositions in the context
projection it hands to providers, and lets a message narrow to `diagnostic`
exactly once at its terminal fact — content that already streamed can be
retracted, but nothing recorded as diagnostic is ever promoted back.

The typed provider boundary (`structured-output`) owns a private draft for each
activation and supplies canonical MAG JSON schema plus request-local
`write_output` and `submit_output` definitions. Editing optionally validates the
whole saved draft; invalid edited contents remain saved. Only standalone
submission revalidates and captures the accepted snapshot. Tool calls and
receipts use canonical conversation facts and the ordinary graph continuation;
accepted completion is recorded there for saved-session reconstruction without rereading the draft.
A final assistant response without submission remains in the conversation and
receives one diagnostic system reminder per stop, continuing the same activation.

The provider boundary quarantines malformed native argument batches before any
execution or recording of invalid assistant calls. Runtime feedback is a
system message, never human-authored input. Model corrections have no retry
budget; cancellation, drain and transport recovery retain their own semantics.

Request-local `tool_specs` travel with catalog `tools` names through the MAG
bridge, conversation invocation and compositor into provider requests. Native
providers project the catalog and request definitions together. A direct
nonempty owner conflicting with an advertised owner is a configuration error;
no request-local tool becomes a global registration.

Provider-native continuation state belongs to the assistant response that
created it. A provider may return an opaque, provider/model-scoped artifact on
its terminal completion; MAG attaches that artifact to the same canonical
`message_completed` fact as the assistant text and tool calls. The conversation
manager persists it and exposes it only through the private model-context
projection, never through conversation snapshots, display projections, or
stream deltas. On a compatible later request, the provider replaces that one
neutral assistant message with its original native output items. A provider or
model mismatch falls back to the neutral message instead of interpreting a
foreign artifact.

The ChatGPT provider uses this path for Responses reasoning, message, and
function-call output items. Encrypted reasoning therefore remains adjacent to
the call it informed across tool continuations, later turns, and saved-session
reconstruction, without exposing readable chain of thought. Artifacts are incremental
per response rather than repeated full-history snapshots. Native compaction
still replaces its completed history prefix; response artifacts in the neutral
tail continue from that checkpoint.

### Model selection

Selecting a model is a request to the provider that owns it, not a fact the
surface may assume. `frontend/chat/model_selection` in the example is the single primitive
behind every entry point — the `/model` picker, `/model <provider> <model>`, and
`/model <model>`:

- The surface records the requested `(provider, model)` pair plus the state a
  failure restores, then emits `chat.model.set`.
- `chat.model.set_ack` is correlated against that pending pair. The matching ack
  adopts provider, model, that pair's reasoning default and that pair's context
  window in one patch, before any turn runs. An ack for another pair — a
  provider hello, a saved-session acknowledgment, a superseded request — changes nothing.
  With no pending selection, an ack is adopted only for the already-active
  provider.
- `chat.model.set_failed`, or the pending provider leaving the connected state,
  restores the captured pair and clears the request. The provider compositor is
  the one place that knows a selection was in flight, so it correlates the
  provider's untargeted turn error into `chat.model.set_failed` rather than an
  anonymous system message. A model list that fails is a separate message,
  `chat.models.list_failed`: the picker shows the reason and keeps the models of
  the last list.
- `/model <model>` resolves against the catalogs reported by
  `chat.models.listed`. It selects only when exactly one catalog offers that
  model; two or more, or none, produce runnable qualified commands instead of a
  guess. `/model <provider> <model>` is the user's own authority and does not
  require catalog membership, so a model id containing slashes works.

`lua/libs/agentic-loop` mirrors the same request/acknowledgment distinction for
execution policy. A `chat.model.set` records only a pending pair; the effective
provider/model changes only on the matching `chat.model.set_ack`, and rejection
leaves the prior pair intact. Its `model_snapshot()` accessor returns an owned
copy of that acknowledged state. A composition may provide both
`agentic-loop` and `lead-workflow` with a resolver that expands this current
selection into its complete model/profile policy. Each mechanism samples its
resolver exactly once before a fresh root or delegated `mag.execute` and puts a
validated owned snapshot on that run. `mag.apply` inherits the target run
context instead of sampling again. The MAG kernel applies the immutable
snapshot at lazy LLM construction, so runtime expansion cannot observe a later
`/model` selection.

The snapshot may also contain a configuration-resolved map of named model
profiles. MAG exposes a typed profile selector, but the names and their concrete
provider/model/effort mappings remain composition policy. Profile-authored LLM
actors resolve only against the map owned by their run; missing profiles fail
construction before provider invocation, and actors added later inherit the
same snapshot. Ordinary actors continue to use the snapshot's current model.

Compaction policy is orchestration metadata, not a provider request option.
`nefor.contracts` owns `CompactionPolicy` and `CompactionThresholds`; the public
facade and actor module expose aliases of those same nominal types. Fixed
`ResolvedModel` and `ModelSettings` values require an explicit policy, including
`disabled_compaction`. Profile selectors carry a Disabled placeholder until lazy
construction resolves the run-owned profile. Every Lua and Rust execution
snapshot requires an explicit `compaction_policy`: `{ kind = "Disabled" }`, or a
closed object containing `soft_percent`, `step_percent`, and `hard_percent`.
The parser validates and separately copies root and profile policies; missing
or null policies are errors in both. The example agent selects Disabled in
`config.active.compaction_policy` and supplies it through its snapshot resolver
for lead turns and dispatched workflows. MAG-authored Disabled remains
`CompactionPolicy.Disabled`; lazy construction lowers it to the explicit snapshot
object without changing compaction capability or notice eligibility. Tool dispatch
shares model identity but does not consume a compaction policy. A root conversation
uses the snapshot's root policy, not its selected worker profile's policy.

### Canonical compaction and asynchronous provider requests

Every MAG provider request, including Disabled-policy actors, waits for canonical
receipts for its preceding conversation writes. A run-scoped broker tracks each
emitted write and its accepted/rejected receipt, prepares the provider capability,
and reads manager-owned context at the required watermark. It is a transport
ledger, not another transcript. Replies are accepted only from the canonical
manager or the matching provider edge; reads and continuations are deferred.

On the bus, `conversation.context.request` can select `view = "history"`
(full `messages` without `tail_messages`, used by the lead) or `view = "model"`
(neither `messages` nor `tail_messages`; the MAG provider boundary reads only
history length, watermark, history identity, policy state, pending compaction
and latest usage). Without a view, the snapshot retains both fields. The
provider compositor reads the untrimmed canonical context locally, including
full history for a checkpoint it cannot use.

Enabled policy uses the latest applicable successful completed-response TOTAL
measurement divided by the advertised **regular** window, with exact unrounded
comparisons. Missing capacity fails preparation rather than inventing a limit.
Soft milestones coalesce to the highest crossed milestone. A notice becomes
eligible evidence only after its canonical append, inclusion in the actual
submitted context, and successful native response have been acknowledged in the
same epoch/history/provider/model binding. A successful nonterminal native round
can establish delivery even without usage; a later error does not erase that
evidence. A hard threshold has priority over soft notices.

`self_compact` is always advertised with an empty argument object. Without
accepted delivery evidence it returns a deterministic diagnostic. Multiple
eligible self calls coalesce into one operation; ordinary siblings go through the
normal gate and settle first. A batch containing both self-compaction and
`submit_output` is rejected before any draft edit or ordinary tool effect.
Compaction freezes a safe prefix before the assistant tool batch; matched calls
and results remain together in the tail.

Conversation-manager records admission and terminal facts. Admission is not
completion: a continuation waits for the matching recorded completion/failure
and a fresh canonical read. Only a completed commit replaces the opaque context
checkpoint and advances the epoch; failure preserves measurement and eligibility.
A pending compaction delta names the accepted request and sequence. The
compositor asks its conversation reader to reconstruct the prefix and earlier
checkpoint as of acceptance, then sends one private request through the provider
adapter. The compositor tracks the request by ID and treats the checkpoint as
opaque. No lifecycle delta carries the
prefix, its tail, or the checkpoint artifact. Manual `/compact`
queries fresh canonical context and binds the same epoch, history, watermark and
safe cutoff before admission. Cancellation and actor teardown
detach pending callbacks, settle/cancel owned operations, and ignore late native
results. Saved-session reconstruction restores canonical facts without provider
effects; a pending operation requires explicit recovery rather than an automatic restart.

Route enforcement is deliberately out of scope: the composition targets a
selection at a provider actor, and that actor decides what it will serve. Nefor
does not template per-model endpoints or carry routing metadata that would let
one provider claim another's models. There is no generic seam that could verify
a qualified pair before the owning provider answers, so an unserved pair
surfaces as that provider's rejection (rollback) rather than as a pre-flight
error. Adding such a seam would be a separate design with its own authority and
lifecycle questions.

### Provider usage

Provider token accounting, completed-response occupancy, and account quota are separate composition contracts. Completion `usage` retains operation-wide accounting; it does not supply the footer's occupancy. The optional `latest_response_usage` object is `{ kind = "completed_response", total_tokens, input_tokens?, output_tokens? }`: the latest successfully completed response's TOTAL, including output, not a cumulative turn total or an input estimate. A valid reported total takes precedence; otherwise exact input plus output may supply it. Cache and reasoning details are subsets, never extra additions. Missing or malformed measurements remain unknown, while measured zero is valid.

The ChatGPT adapter emits an existing nonterminal `usage` progress event after each successful native Responses round, with `latest_response_usage` and provider/model/request correlation, and carries the latest measurement on final completion metadata. A later failed, incomplete, or unmeasured round does not erase it. The generic provider compositor stages preliminary per-request usage until successful completion; it never derives occupancy from billing aggregates or estimates. MAG preserves the measurement in per-round assistant completion metadata independently of whole-turn aggregates.

Conversation-manager validates active request/provider/model correlation and records `response_usage_recorded` facts at the active history head. Canonical snapshots and deltas drive the chat measurement. Saved-session reconstruction and rewind select the latest applicable fact or completed assistant metadata on the current history ancestry. New conversations and incompatible provider/model changes clear the displayed measurement; retries, tools, streaming, failed attempts, and successful responses missing usage retain it. Failed compaction retains it; successful compaction invalidates pre-compaction measurements until a new measured response. This is a measured snapshot, not a prediction of the next request's size.

Model listings expose `context_windows` for default/regular capacities and optional `max_context_windows` for advertised maxima. They remain distinct: ChatGPT's `context_length` supplies the default and `max_context_window` supplies only the maximum. Chat caches capacities by provider AND model, clears missing metadata, and adopts or rolls back both with model selection. The footer boundary is `current_context_tokens` (latest completed TOTAL or unknown), `max_tokens` (default capacity), and `max_context_tokens` (advertised maximum). Missing maximum does not imply an extended window.

The example agent's `chat/context_bar.lua` supplies the footer opinion: inline used count, stationary centered labels on background-colored regions, and percentage against advertised maximum (or the default in a single-window bar). Extended regions are blue through the default, yellow through the rounded 85%-of-maximum threshold, and red through maximum. The threshold rounds to the nearest 10,000 tokens; for 272,000 default and 872,000 maximum the labels are `272k`, `740k`, and `872k`, so 108,000 used displays `108k` and `12%`. Fill moves underneath labels; only visual fill caps at capacity, so over-limit counts and percentages remain visible. Absent/equal/inconsistent maxima use one default window; small or overlapping regions collapse rather than inventing thresholds. Unknown usage shows `?`, not zero; absent capacity adds neither bar nor percentage. Extended/single-window bars request 28/12 colored cells plus dividers, growing when needed to fit labels. The footer reserves the measurement's width before allocating the remaining row to gate, model, reasoning, and usage text. Long identity text clips instead of pushing the bar and percentage offscreen. A narrow sidebar layout can leave little or no visible identity text; rows narrower than the measurement itself can still clip. The bar geometry remains capacity-based, not usage-dependent. The regions are display policy, not automatic compaction or worker context limits.

For accounting, providers may add normalized optional billing evidence such as cache reads and writes, reasoning tokens, cache-inclusion semantics, and a returned service tier; absence is distinct from numeric zero. When an operation makes multiple provider requests, `billing_components` retains one entry per request so pricing can apply request-size thresholds and effective tiers. Missing request usage makes `billing_components_complete` false and suppresses aggregate totals; aggregate overflow makes `aggregate_totals_exact` false while preserving exact components. The ChatGPT adapter marks input as cache-inclusive and never invents cache-write counts. Diagnostic `context_input_tokens` estimates do not drive occupancy. The example TUI can set `presentation.usage.quota = "none"` in `frontend/chat/init.lua` to omit example agent quota commands and values without changing token accounting. Missing upstream usage never implies this quota policy.

The public `p.usage` compositor contract is:

- `usage.exposures = { { usage_id, initial } }` names the accounts this provider answers for. Every ID must be `<actor-name>/<local-name>`, and an actor may list each only once.
- `usage.subscription = { usage_id, request_kind, updated_kind, error_kind, extract }` adapts a provider-native account snapshot. The compositor owns requests and extraction.
- `usage.contributions = { { usage_id, extension, byok_extension, currency, event_kind } }` adapts authoritative completion metadata into a provider-owned session value, including deduplication and saved-row reconstruction.
- Values are `{ kind = "subscription", ... }`, `{ kind = "monetary", amount, currency }`, `{ kind = "free" }`, or `{ kind = "unknown", reason? }`.

`nefor.account_usage_protocol` has the two public messages. `account_usage.query { usage_ids }` asks for accounts by ID, and each provider answers for the ones it exposes. `account_usage.values { values = { { usage_id, usage } } }` carries that answer, and every later change of a value. An account the provider has not read yet is requested from its process and published when it arrives, as `unknown` with a reason when it could not be read. The example agent's screen asks once after `sessions.session_start` and again on `/usage`, where an account is shown as unavailable when its provider is not running or answered `unknown`.

Runtime `account_usage.*` traffic is live control-plane state. The session writer records it, but saved rows are handed to providers' `read_old` handlers for local reconstruction rather than sent back through the live bus. A provider needing reconstruction records only its provider-namespaced durable contribution event in the normal session JSONL. A total the compositor can no longer tell, because a response came without its cost, is recorded the same way, as `unknown` with the reason. When opening a saved session, the compositor rebuilds its ledger from those records, with the same calculation as live ones (`lua/libs/compositors/provider-accounts.lua`), without contacting the provider or publishing saved rows. An engine runs one session, so a ledger never carries over to another. Account snapshots such as ChatGPT subscription quota remain live provider state rather than reconstructed history. Public surfaces must state the same policy: the example agent keeps configured `account_ids` in the persistent supervised TUI across engine replacement and clears configured `session_ids` until their owner reconstructs or reports the new session.

The generic OpenAI-compatible Rust plugin owns transport recovery as part of its HTTP/SSE boundary. Connection failures, HTTP 429, and every HTTP 5xx response share one bounded retry budget. An SSE transport failure after successful headers can replay within that budget only before text, reasoning, or tool-call state exists; once any such state has escaped, replay is rejected to prevent duplicate output or effects. Retry progress remains observable to the composition. The plugin otherwise only parses transport facts: standard token fields remain optional; unknown upstream usage members are preserved under `usage.extensions`, and the upstream completion ID is carried when present. OpenRouter `reasoning_details` arrays and the plaintext `reasoning` / `reasoning_content` fields are retained as mutually exclusive native continuation artifacts, separate from display reasoning. Structured details take precedence; plaintext continuation comes directly from provider fields, never from the display transcript. A later assistant message restores one only when its private provider context matches the same provider instance, exact base URL, model, and artifact format; incompatible context falls back to the provider-neutral message, while malformed compatible context fails rather than silently losing required reasoning. Lua instance configuration supplies additional request-body members and the semantics that interpret extensions. Missing usage or completion identity is not turned into authoritative zero accounting.

Stateful OpenAI-compatible chats retain the producing model with each history entry. Model changes filter native reasoning only in the outgoing request view: an in-flight turn continues with its captured model, late responses retain their original ownership, and switching back restores compatible artifacts. Restoring a chat resolves its model once against the current default before checking its history. Native reasoning remains provisional until `finish_reason`; a clean stream end before that boundary is an explicit failure, and cancellation never publishes a partial native artifact as a completed continuation.

The ChatGPT Responses provider uses a stronger provider-round boundary. Streamed
deltas and native output items are provisional until a semantic terminal event;
a transient stream failure emits an explicit discarded-attempt observation and
replays the provider round. Conversation-manager retains the interrupted attempt
as audit-only `discarded` history while excluding it from provider context, and
the chat projection retracts it from the surface. Local tool calls are not
delivered until the successful round commits, so provisional function-call state
does not imply an external side effect. Recovery is unbounded until cancellation
by default, with an optional elapsed limit owned by provider configuration. Each
request retries on its own; none waits for another.

## Provider HTTPS trust

Network-owning Rust providers construct HTTPS clients through the
`nefor-provider-toolkit` crate. It preserves reqwest/rustls's bundled WebPKI public
roots and adds certificates loaded from the platform trust store (including
macOS Keychain roots). Individual native entries which the platform loader
rejects are counted and logged without certificate contents; if loading yields
no certificates and reports errors, provider startup fails visibly. Hostname
and certificate-chain validation remain enabled. This is provider mechanism,
not engine or Lua policy, and there is no custom-PEM configuration surface.

### The Lua executor

The Lua executor is its own crate (`executor/`, binary `nefor-lua-executor`).
It takes the control channel's commands and frames, line framing and spawn
specs from the engine crate (`engine/src/bus/`). The wrapper
selects stderr and starts `nefor-engine` with the executor as its initial
command. The engine runs that command unchanged with the bus socket on
stdin. The executor parses its own private arguments. Native modules loaded
by the executor resolve Lua symbols from the executor itself.
The executor is one ordinary bus client: it publishes batches, reads from a
position, starts and stops processes, and exits the engine through the same
commands any client could send.

Lead-workflow deadlines use the in-process
`nefor.process.after(delay_ms, callback)` timer (returning a cancel function),
not shell processes. The callback runs on the Lua owner just like a process
callback.

A composition that uses only owned process operations can call
`nefor.engine.refuse_sync_processes()` during config boot. The opt-in is
permanent for that VM. The executor then refuses `nefor.engine.exec`,
`os.execute`, and `io.popen` before they can launch, including through aliases
saved before opt-in. Calls made before the opt-in (installing packages) are
allowed. The opt-in raises after config boot. This is not a sandbox: trusted
native Lua loading remains available. The stock composition installs missing
packages with git and their build steps (stopping startup with their output on
failure), then selects refusal. Package preparation (`--prepare-packages`)
exits before the opt-in.

### Asynchronous executor callbacks

The engine owns the one ordered in-memory bus. The executor reads it from a
position, so a late reader catches up through the same read as new appends.
Runtime tasks never invoke Lua directly: process stdout, stderr and exit
observations, timers and bus entries all run on the Lua owner thread, one
bounded callback turn at a time. A process's stdout published before its exit
is folded before the exit callback runs.

## Control plane

The lead operates on run statuses and results, not by inspecting every internal message in a graph. MAG run results are delivered inline on bus events, and the lead-workflow tools expose graph status and output lookup as control-plane conveniences.

Persistence is not an engine promise. The engine keeps an in-memory log for dispatch and prefix catch-up while the process is alive. Long-term session and MAG-output persistence are Lua/plugin mechanisms owned by the example agent libraries and MAG kernel integration.

## Session MAG project builds

The example agent opts into `mag.build` at the lead, file preview/apply, and generated
expression sites. It selects one persistent writable store at
`nefor.fs.data_root() .. "/mag/cache"`, shared across sessions. Config and package
sources stay in their original (potentially immutable) roots; no lead source is
copied into session storage. Compiler identity and exact project inputs partition
the store. Runtime provider/model snapshots remain execute-only overlays.

Composition passes the same policy table to
the lead loop as `lead_program = { project_build = policy, ... }` and to
`require("libs.lead-workflow").new { project_build = policy, ... }`. The latter forwards it
to every MAG source compilation. Policy is `{ cache_dir = "/absolute/writable/path", no_cache = false }`;
`no_cache` is optional. Omitting `project_build` or supplying `false` selects cold
`mag.load`. Settings are copied at configuration time. The shared
`libs.mag-workspace.compile_request(id, project_root, entry, module_roots, policy)`
constructs either request without selecting global paths or altering correlations.

Config roots supply `mag.toml`. Each calling node authors into its own workspace
inside its run's folder under the session's MAG folder (`runs/<run id>/<logical
node path>/`; the lead is the one exception and keeps `lead/`; see `lua/libs/lead-workflow/README.md`), and that workspace is the project
root of its compilations. A workspace's first write
creates the workspace and only a missing minimal `version = 1` manifest, never
replacing authored content (even an invalid manifest). Files and deltas need no
per-entry manifest edits; generated
`eval/eval-N.mag` names remain distinct compile identities. The lead's
program is loaded once per session with `keep: true`: MAG holds it and answers
with its hash, which `mag.execute` names. The compiled program is hundreds of
kilobytes of the config's own source, so it stays off the log and out of the
session file. Subsequent turns use the same run without rebuilding.
Across sessions the same config project and store can hit. Pending-request
cancellation still discards late replies, regardless of build status, and does not
evict inert cache records.

MAG runs one blocking compiler job at a time. `mag.load` and `mag.build`
share a five-request pending FIFO in dispatch order. Five slots cover a
four-call tool batch (a batch size exercised by the example agent's tool-resume
process test) and an independent lead load behind an already running job.
The slots are interchangeable: no request has reserved capacity or priority,
and the FIFO is separate from the unchanged 128-frame MAG stdio ingress and the
engine's uncapped queues. Admission never waits for a slot. If all
five slots are occupied and the running completion is not ready to settle,
MAG replies with a correlated `mag.error`; the rejected job does not run.

The queue holds request arguments and reply IDs, not file snapshots. A job
reads project configuration, source files, and cache state when it runs.
Dispatch alone preflights against the running graph runtime and sends each reply
before starting the oldest pending job. Once dispatch observes closed stdin
ingress, it stops admitting and starting compiles and discards unsettled compile
results, even while buffered noncompile events still drain. Observed writer
closure also stops compile work. The process
exits without waiting for an executing blocking compiler job, which cannot
publish a reply on its own.

`mag.loaded.build` diagnostics are outside the immutable artifact. They do not
change preview, run ownership, or execute/apply behavior. Source readiness does
not activate an installed generation: adoption requires a separately authorized
compatible runtime/config installation and a new process.

## Lua actor failure reporting

Actors report expected failures in messages for the work they handle. Only
the actor knows which requests are affected and what needs cleanup.

A Lua callback that raises is a bug, not an expected failure. The executor is
the one place that catches it, whichever callback it was: a bus handler,
plugin output, a process observation, a timer, a socket or subprocess callback,
or a deferred task. It logs the whole error and publishes one
`actor.handler_failed` event whose bounded `message` starts with the error and
continues with its traceback. The other readers of the same row still run. A
bus handler that raises on such an event is only logged, so it cannot feed
itself. The event never ends a request: the runtime cannot know which work was
affected.

The example's frontend actor subscribes to the event itself, apart from the
chat's projections, and shows the error with the terminal's `frontend_error`
command. That works when the chat's own update or view is what raised, and
before a session opens. The line stays until the next key press or
submission. In `exec` the same event becomes an `error` frame.

## Owner-local delivery failure settlement

`core.envelope.checked_emit` and `checked_emit_as` return executor admission
rejections before publication to the emitting owner. JSON encoding retains the
composition's explicit fail-fast policy; checked emission does not contain
arbitrary application exceptions. Enqueue is not proof of peer consumption.

The lead loop publishes without a check: the config and the engine share one
log, so publishing fails only when the engine itself is gone. The
detached-run registry retains `rejected` admission outcomes separately from
executor terminals, with no fabricated `mag.run_result` or canonical body.
The config handles outstanding MAG operations on exit, after folding any final results. A refused write is not an exit.

Lua read-only tools and lead-workflow translate rejected output into one small
correlated tool error. Config-provided read-only tools settle at most once,
even if they raise after returning a result. In `exec`, turn completion and
shutdown are distinct. One-shot mode initiates shutdown when the matching
turn finishes. Server mode continues until stopped or interrupted.

### Provider loss and startup readiness closure

A provider's loss
arrives as its process observation, and a row its actor failed to hand over
part way settles as unknown loss too; a failed generate request settles alone.
The provider settles its pending completion, compaction and model-selection
obligations before publishing the existing correlated failures. Loss is
unknown, not an effects-free rejection: the provider may already have received
the request.
Late completion, model and compaction acknowledgments do not restore settled work.

The example waits for saved-state reconstruction and live readiness before
accepting exec input.
On shutdown it settles active work and requests a journal flush. Only the
matching successful flush allows it to send `flushed`. The frontend replies
`flush_received` before the config stops the engine, so a queued write cannot
be mistaken for delivery. Missing confirmation is a failure.
