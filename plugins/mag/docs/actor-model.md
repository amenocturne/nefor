# Actor model

## Fixed transforms and actor lifecycle

Artifact v4 has one runtime inventory: capability actors. Fixed composition uses
anonymous compile-time transforms — `Unit`, `Project`, `Pack`, `Unpack`,
`Assemble`, and `EmptyList` — carried by boundaries, routes, and messages. They
have no runtime IDs, registry entries, logical membership, construction,
firing, lifecycle events, or output persistence.

`Assemble` is destination-owned state. Its key is the concrete destination plus
`Assembly.path`; each key owns one FIFO queue per explicit slot. A complete
cohort consumes one value from each slot in slot order, preserving equal-typed
branches and one producer feeding multiple slots. Incomplete cohorts do not
fabricate completion. `Unit` is an ordered status transform, while `Project`,
`Pack`, `Unpack`, and `EmptyList` reshape values without creating rows.

Top-level routes connect only `ActorEndpoint` ports and carry ordered transforms.
Initial and template messages do the same. The result boundary is a
`StoredBoundary` of actor-output leaves and through flows, so result observation
also applies transforms directly; no synthetic output actor exists. DynamicList
items settle only after explicit completion. The intentional `traverse.result`
row is a real capability actor used by dynamic traversal, not a fixed-transform
placeholder.

## Interface

An actor is anything that can receive messages. That is the whole interface;
it never grows. Messages include signals — signals are ordinary messages with
reserved kinds, nothing special at the bus level.

Actors are lightweight in-memory constructs with workflow-scoped lifecycles.
They are not engine constructs and not processes: the engine knows plugins and
how to execute Lua, nothing more.

From the runtime's point of view an actor is used as a function: fire its
input message, black box until it returns its output. Completion is
returning — per activation; a node activated twice returns twice. What the
runtime does with the returned output (routing, operations) is described in
ir.md.

The kernel holds one actor inventory **per run**: a single map from actor id
to registered spec and lazy instance, shared across all factories. Spawn and kill
change actor lifecycle; a separate run-owned topology indexes all routes. Runs are concurrent — each `mag.execute` gets its own
run context (inventory, routing/firing state, correlations, modification log),
created at run start and dropped at run end — so actor ids, routes, and sends
resolve within one run only, and two runs of the same program coexist without
touching each other (see Run contexts in ir.md).

**Actors are unaware of the bus.** The mag plugin, like any plugin, receives
every bus message; what it does with them is its own business. It filters and
delivers to actors through the kernel — so the kernel is an actor's entire
world: every message an actor receives arrives from the kernel, every message
it emits goes through the kernel. No actor subscribes to, or even knows about,
the bus underneath.

**Actors hold no lifecycle authority.** Composing, spawning, and killing are
environment operations — actors never spawn actors. Composition that depends
on runtime results comes through immutable environment-side declarative
operations (see ir.md). An actor receives messages and emits messages, nothing
else.

Operation triggers use the same ordinary output envelope as routing. Their
declared wire is `kind`; `value` is the complete semantic value of the port.
For example, an agent result carries either the complete `T` or complete
`AgentError` under `value`, with its compiler-issued constructor identity in
`semantic_type_id`.

## Factories

A factory is a Lua-defined constructor: given an actor id and setup params, it
creates the actor and confirms creation with a ready message for that id.
Construction is lazy — the kernel invokes the factory at the actor's first
satisfied input contract, never at modification apply (see Lifecycle).
Factories are the trait layer — abstract shapes that become concrete actors
when MAG instantiates them.

Two obligations:

- **Accept the id, sign with the id.** Every outbound message of an instance
  carries its actor id. With several actors running, each is individually
  addressable and none is affected by messages meant for another.
- **Declare the contract.** Each factory states the input shapes it accepts,
  the output shapes it produces, and the signals it handles. Composition
  type-checks against declared contracts; nothing selects inputs by sniffing
  their shape. In a cyclic composition (the agentic loop), which output exits
  the cycle is a type fact — a declared algebraic type or product, e.g.
  `ProviderInput -> core.types.Result<AgentError, TextAnswer>` — never a
  position heuristic. The input side carries firing semantics the same way:
  single or nominal-ADT owner types fire per complete value, while a product fires on all components
  (see ir.md, Firing).

### Construction and delivery

`construct(id, params, emit, deps) -> instance`.

- `id` — the actor id; sign every outbound message with it.
- `params` — authored plain data from the modification (opaque to the kernel).
- `emit` — the outbound sink; the instance's whole world for sending.
- `deps` — kernel-injected capabilities (runtime closures the MAG program can't
  author, including the structural result writer). Distinct from `params` by
  design:
  params are data, deps are the kernel's side-channel.

The instance exposes `deliver(activation) -> completion`.

- **activation** is one of
  - graph — `{ shape = "single"|"union"|"product", messages = { { from, tag, message }, … } }`
  - reply — `{ kind = "reply", ref, result, error }` (a correlated capability response)
- **completion** is the return value the kernel applies:
  - `"ok"` / `{ status = "ok" }` — success; the kernel emits `mag.Unit` along the
    actor's dependency edges.
  - `{ status = "failed", failure = <tag>, value }` — a computed failure; the
    kernel emits `<tag>` where the failing actor routes it (composed failure
    handling). An UNROUTED failure does not vanish: the kernel escalates it to
    the control plane as a `mag.run_failed` lifecycle event carrying the
    failure detail (`value.error` when present), and the host fails the run
    (`mag.run_result status:"failed"`).
  - `nil` / `{ status = "pending" }` — deferred (async); completion arrives later
    as a reserved emit.
The Lua factory declaration can opt in with `queue_while_busy = true`. The
router then holds complete graph activations in a per-actor FIFO until the
current activation settles, and delivers the next after routing its status.
Partial input still assembles as usual; capability replies and control signals
are not queued. An unrouted failure stops delivery, and killing the actor
clears its queue. Without the opt-in, overlapping graph activations are still
delivered directly.

Declared outputs flow through `emit` (routed by tag); the return value is only
the completion status. Reserved emit kinds the kernel intercepts: `mag.ready`
(the readiness confirm — emitted inside `construct`, which lazy construction
places at the first activation, so it coincides with beginning work),
`capability.invoke` (a correlated request), `mag.complete` / `mag.failed`
(the async completion of a deferred activation), and `mag.RunComplete` (the
terminal result). Kernel-synthesized status
tags (`mag.Unit` on success, the failure tag) are emitted by the kernel, never
returned by a factory and never declared as outputs — a factory does not know
a dependency edge exists.

**No construct-time emitters — a rule, not a flag.** The only thing a
constructor emits is its `mag.ready` confirm. Actors are driven: every output
is produced inside `deliver`, in response to an activation. Spontaneity lives
in the modification's initial `messages`, never in a constructor — a factory
that emitted data or started timers at construct time would make construction
timing observable behavior, and lazy construction deliberately keeps it
unobservable (a never-activated actor never constructs). All shipped
factories conform; a new factory must too.

## Lifecycle

Construction is lazy: spawn registers, first firing constructs. The
convention:

1. **On spawn request the kernel registers the spec** — id, factory, params,
   input/output ports — in the inventory. Top-level topology is installed
   atomically with these specs: senders resolve destinations, and messages to the id are accepted
   whether or not an instance exists. The `mag.actor_spawned` lifecycle event
   fires here, at registration.
2. **Messages feed the id's firing machine immediately** (ir.md, Firing). A
   single or ADT input contract is satisfied by the first compatible arriving message;
   a product input buffers components in its sender-bound slots until every
   slot holds one. Partial inputs queue in the machine — discriminated by
   actor id and edge, not replayed from the bus — so no separate pending
   mailbox exists.
3. **The factory constructs at the first satisfied input contract.** The
   instance is built, emits its `mag.ready` confirm (surfaced as
   `mag.actor_ready` — ready MEANS "began work"), and the first activation is
   delivered immediately after. Later activations reuse the instance.

An actor whose input contract is never satisfied never constructs: no side
effects, no timers, no provider handles — a routed-but-never-activated actor
(the tool leg of an agent that never calls a tool) costs nothing and never
readies. Externally the lifecycle is unchanged and monotone (never-existed →
alive → dead): a registered-but-unconstructed actor counts as alive —
duplicate spawns no-op, sends to it are accepted.

The buffering lives in the kernel because it is the flip side of kill —
spawn = register + buffer, kill = unroute + drop — and factory-side buffering
would have every factory reimplement the same machinery.

### Canonical observation interface

MAG publishes execution facts, never consumer presentation. Every plugin still
receives the shared bus; each consumer actor projects the facts it needs in its
own Lua state.

- `mag.actor_spawned { run_id, id, factory, spec }` owns the immutable actor
  structure once: factory, type arguments, params, and input/output endpoints.
  Routes belong to the run topology, not this actor lifecycle fact.
- `mag.nodes_declared { run_id, nodes }` precedes spawn events for the same
  validated modification and preserves authored logical node paths for
  recursive inspectors. It is presentation ownership only: actors never
  observe it, and dotted actor ids imply no hierarchy.
- `mag.arrival { run_id, arrival_id, from, edge_id, wire,
semantic_type_id, semantic_type, constructor_id, value }` owns one complete
  payload. Fan-out reuses the same arrival; it does not copy the value per
  destination.
- `mag.firing { run_id, id, firing_id, port, shape, arrivals }` records one
  activation by referencing arrival ids. `id` identifies the actor;
  `firing_id` is unique within the run. It carries no payload copy.

For a `run-tool` call, the public invocation's `invocation.tool_slot` gives
`{ firing_id, index }`. Match the public capability ID (the envelope `id`
equals `invocation.capability_id`), not the gate-private request or result
ID. A `generic-tool.ToolHandle` arrival instead gives the originating
`control_metadata.firing_id`; its results keep input slot order. In either
case, use the run and firing IDs to find the executor's `mag.firing`, then
follow its input arrival ID to `generic-tool.ToolCalls` (internal agent) or
`nefor.tools.ToolCalls` (public model node) and select the entry
with the same one-based `index` in `control_metadata.tool_result_refs`.

That entry carries `conversation_id` and `tool_call_id` for the existing
`conversation.tool_result.request` when the inspector opens a row. It
identifies a call, not a durable result: the conversation reply determines
whether text is available. Standalone calls have no conversation reference;
provider-native and request-local settlements do not become executor slots.
The `tool-result` adapter marks the prepared `ProviderOut` with
`control_metadata.tool_result_input_firing_id`. Its firing links back to the
incoming handle, and the prepared turn preserves slot order. An inspector
uses that same reference for both raw handles and prepared turns; neither
arrival contains the final allocated text used for display.
- `mag.diagnostic { run_id, from, diagnostic }` carries serializable domain
  diagnostics such as validation failures or process exit facts. Diagnostics
  describe what happened; they do not prescribe a view.
- Provider completion and tool events remain their canonical bus events. MAG
  preserves invocation provenance on requests so a consumer can correlate the
  subsequent request-id stream locally; MAG does not wrap or replay those
  events as actor display data.

`mag.modification_applied` is a structural summary (`spawned`, `killed`) rather
than a second copy of the modification. Spawn specs and arrival facts already
own the data. Rejected modifications may retain the attempted modification as
diagnostic evidence because no accepted fact owns it.

Aliases, chronological activity lists, hidden/expanded formatting, and
factory-specific affordances belong to the consumer. For example, the TUI may
derive a local `last` input/output alias, but `last` is not part of MAG's
interface and is never persisted as another payload.

### Activity (control-plane events)

Construction is signaled once, by `mag.actor_ready`. Everything after is a
cycle of activations, and the kernel announces each one's busy window as a
pair of control-plane events (snake_case, run_id-stamped like the rest):

- `mag.actor_busy { run_id, id }` — an activation was delivered to the
  instance (routing's activate, after construct on the first firing). The
  actor is doing work: an llm actor is busy for exactly its provider round,
  a run-tool actor for exactly its tool call.
- `mag.actor_idle { run_id, id, busy_ms }` — that activation's completion
  settled: a sync return, an async `mag.complete` / `mag.failed` ack, or a
  capability reply resolving a pending completion. Failed settles emit idle
  too (alongside the failure's own routing/escalation). `busy_ms` is the
  window's length.

The pair strictly alternates per actor. An actor that fires again immediately
just opens a new window — busy follows idle, never nests — and overlapping
activations extend the one open window instead of emitting a second busy.
Consumers get activity-honest state for free: busy = working, between
busy/idle = constructed but idle (an agent loop's actors visibly take turns).
The cost is two events per activation — accepted; the session log already
carries per-round provider traffic, which dwarfs this.

## Signals

The conventions are Unix-shaped. You can write any actor you want and ignore
all of it — but the system expects the shape, and non-conforming actors lose
the graceful path, not the system its correctness.

| Signal | Analog  | Semantics                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| ------ | ------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| kill   | SIGKILL | The kernel unilaterally deletes the id from the inventory and drops its buffered slot inputs — no further messages route to it, nothing waits for it, no handler can veto or delay the removal. A dying instance is then handed one final kill message: handling is optional, but an actor holding live external work (an open provider request) implements the handler to abort it. A kill before construction just drops the spec — no instance exists, so there is no courtesy delivery; `mag.actor_killed` still fires for observability |
| drain  | SIGTERM | Finish or abort current work, flush outputs, then die. The handleable convention actors are expected to implement                                                                                                                                                                                                                                                                                                                                                                                                                            |

The universal set stays aggressively small: each entry taxes every actor
forever. The bar is "the system cannot work without it", not "handy".

### Kill reasons (control-plane events)

Every `mag.actor_killed` lifecycle event carries a `reason` naming why the
kernel killed the id — display semantics for consumers, not mechanics: kill
handlers run, abort envelopes flush, and ordering is identical for every
reason.

| Reason         | Emitted when                                                                           |
| -------------- | -------------------------------------------------------------------------------------- |
| `modification` | a kill entry in an applied modification — the mid-run control-plane kill (the default) |
| `run_complete` | run-context teardown after the selected structural result output was emitted           |
| `run_failed`   | run-context teardown after an unhandled actor failure ended the run                    |
| `killed`       | run-context teardown for an outright kill (`mag.kill_run`)                             |
| `reaped`       | session-boundary sweep: a new session's `begin_run` reaped a stale context             |

Consumers render `run_complete` teardown kills as completion — the node stays
done, so a successful run never repaints as terminated — and every other
reason as a real kill.

**No injected behavior.** There is no wrapper that composes standard handlers
around actor logic. An actor's source is the whole truth: reading a factory
definition shows exactly which signals it handles and how. Conformance is
verified by reading, not trusted to machinery.

## Cancellation

There is no generic cancellation contract. Each plugin's API is the statement
of what cancellation means for it:

- Pure plugins (request → response, no state, no expensive resources — e.g.
  `da`): nothing to cancel. Fire-and-forget; an unread response is already
  clean. Zero overhead by construction.
- Stateful plugins (e.g. a provider with an open streaming call): the abort
  primitive is part of that plugin's own API, with its own shapes.

Factories that use a cancellable capability write an explicit signal handler
with the plugin-level message shapes inline — low-level details live where
low-level knowledge already is (the factory necessarily knows the plugin's
request shapes; it knows the abort shape too). When several factories share a
stateful plugin, the plugin's Lua-side adapter module owns the messy envelope
once and factories call it: reuse via library, not via protocol.

## Canonical payloads

The message shapes the shipped factories emit and consume, as they exist in
code today. Every outbound message is id-signed (`from = <actor id>`, omitted
below). These are pinned contracts: a producer emits exactly this, a consumer
reads exactly this — no alias fallbacks, no shape sniffing.

| Kind                          | Emitter → consumer            | Payload (beyond `kind`, `from`)                                                                                                   |
| ----------------------------- | ----------------------------- | --------------------------------------------------------------------------------------------------------------------------------- |
| `nefor.tools.ToolCalls`       | graph → standalone tools      | `value = { calls = { { id, name, args }, … } }` |
| `generic-tool.ToolCalls`      | provider actor → run-tool                | `value = { calls = { { id, name, args }, … }, request_local_tools = { name, … } }` |
| `generic-tool.ToolHandle`     | run-tool → tool-result        | `results = { { id, name, output, error }, … }` (index-ordered to the calls)                                                       |
| `generic-provider.TextAnswer` | llm → result boundary         | `result` (raw provider result); `text?`, `text_answer?` (lifted when result is a table)                                           |

The llm factory is the provider boundary: it normalizes the provider's native
tool-call shape (`name`/`arguments`, or a nested `function`) into the pinned
typed `ToolCalls` value once. Neither wire accepts already-settled calls. The
provider instance retains intrinsic settlements in private slots. The tool-result
actor emits one prepared live batch in ProviderOut's value, not a copy of the
raw ToolHandle. It retains image content and, for oversized text, only the
usable ends, original byte count and persisted path. ToolHandle and the
prepared batch still go to graph consumers and to the immutable output file
for that occurrence. Their additional arrival observations carry only ordered
call identities, status and any per-call output path: a prepared batch is not
a canonical conversation settlement, and session resume does not restore live
MAG node inputs. The provider merges these
with its private settlements in model order before applying the whole-batch
context budget. The tools actor requires an explicit list of tool names; an
empty list grants no tools. A non-object argument settles its slot with an
error without calling the gate.

### llm params

Authored data on the llm actor spec:

| Param              | Meaning                                                                                                                                                                                                                                                                               |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `provider`         | provider capability name — required                                                                                                                                                                                                                                                   |
| `model`            | provider model id — required                                                                                                                                                                                                                                                          |
| `system`           | system prompt; rides the request's `system` field every round                                                                                                                                                                                                                         |
| `tools`            | advertised tool list for the call                                                                                                                                                                                                                                                     |
| `reasoning_effort` | optional reasoning effort for the call; omission reaches the provider wire as omission, while an explicit string is forwarded unchanged                                                                                                                                               |
| `provider_options` | optional opaque JSON object forwarded unchanged to the selected provider; interpretation belongs to that provider                                                                                                                                                                     |
| `history`          | transcript seed: an array of provider-dialect messages (role-tagged turns; assistant tool-call turns in the wire shape the transcript records) that becomes the owned transcript's initial contents at construct — every round replays it ahead of the turns the instance accumulates |

`history` is the turn-as-function seam: the lead's turn is a short-lived
kernel program over a persistent chat, `(history, message) -> response`, and
the spawner passes the conversation so far as content via params (the
per-actor params overlay) — never paths, so construct stays I/O-free. Because
the llm actor already replays its full transcript to a fresh provider chat
each round, a seeded prefix and accumulated turns are indistinguishable at
replay.

System precedence: `system` and `history` are orthogonal channels. `system`
is THE system-prompt channel; a system-role entry inside the seed is neither
lifted into the request's `system` field nor stripped — it replays verbatim
as an ordinary leading transcript message. A spawner forwarding a transcript
that already contains the system turn passes it through exactly one channel.

A malformed seed (non-array, entry without a `role`, non-array `tool_calls`)
fails construction with the offending detail; the instance never binds and
the kernel escalates the construct failure as a run failure.

The direct `llm` factory schema is the table above: `provider`, `model`,
`system`, `tools`, `reasoning_effort`, `provider_options`, and `history`. The MAG bridge
forwards `model`, `tools`, `reasoning_effort`, `provider_options`, and a typed
agent's request-local `tool_specs` through `conversation.provider.invoke`; the
selected provider compositor reconstructs its canonical direct-completion
request from that command and conversation-manager's owned context. `provider`
selects the provider actor at construction. For explicitly concrete authoring, `ResolvedModel` carries the
provider, model, and reasoning effort and represents effort with
`nefor.actors.reasoning_effort` or `nefor.actors.no_reasoning_effort`; the
kernel lowers that closed record once to a non-empty string or field absence.
Raw runtime artifacts may supply the already-lowered optional string.
Arbitrary provider-specific reasoning settings are not shipped through this
path unless both the bridge and the provider schema add them; use
`reasoning_effort` in MAG examples instead of provider-specific reasoning
knobs.

A fresh delegated execution may carry an immutable `model_snapshot` with a
non-empty current provider/model, optional non-empty reasoning effort, optional
opaque JSON-object provider options, and a
closed `profiles` map from configuration-owned names to the same concrete
fields. Selecting a profile replaces all four model fields; omission therefore
clears options from the current model instead of inheriting them. The control
plane resolves that whole value once; the kernel stores one
owned copy in the run context and applies it only while constructing `llm` and
`structured-output` actors. It therefore covers initial actors, declarative template
expansion, and actors added through `mag.apply` without rewriting their
inventory specs or consulting live catalog state.

`nefor.actors.agent<M, I, O>` accepts one exhaustive resolver from a
configuration's finite model vocabulary to `AuthoredModel`, the sum of a
concrete `ResolvedModel` and `ModelProfile`. A concrete arm uses the snapshot's
current model, preserving the current-only behavior. An arm may instead return
`nefor.actors.model_profile("name")`; the compiled actor then carries that
authored selector and lazy construction resolves it from the run snapshot's
`profiles` map. A configuration can close over that resolver with its own
concise generic constructor. Selecting `DynamicList<Item>` as its output chooses
the runtime collection producer protocol; ordinary workers pass to `traverse`
without a separate agent template API. Nefor does not define a second model vocabulary
or concrete-only shortcut family. An absent profile fails actor construction
before any provider invocation. Profile names and their concrete
provider policy belong to the configuration; Nefor treats them as opaque exact
keys.

Selected provider/model/effort override authored and overlaid values; omitting
selected effort explicitly clears authored effort. Runs without a snapshot
retain authored concrete-model behavior, while a profile-authored actor requires
a snapshot and authoritative `subagent` executions fail closed if the snapshot
is absent. A live `mag.apply` cannot replace the target run's snapshot or an
actor's compiler-derived profile selector.

### Ordinary workers and runtime traversal

`traverse<I, O>(id, worker)` accepts a closed, operation-free ordinary
`Node<I, O>`, including deterministic compositions and agents. Each authored
actor carries an explicit templateability contract. Arbitrary low-level actors
default to unsupported; audited constructors declare complete parameter
relocations, with `conversation_peer` references relocated by identity rather
than by string replacement. Structural workers may contain zero actors; local
fixed-transform references remain ordered route/message data, not actor parameter
relocations.

The internal template receives each occurrence's complete item through a checked
expression-bound message on the exact worker input wire. Records, products,
sums, and Unit retain their semantic evidence. Template endpoints and logical
members use only local or existing actor references; fixed boundaries and
transforms are carried inside routes/messages, never referenced as template
entities. Compilation checks the closed worker boundary, routes, product
assignments, hierarchy, and relocations; runtime preflight independently checks
serialized templates against factory contracts. Streaming workers and nested
operations remain explicitly unsupported.

Template hierarchy uses an explicit trigger-path reference, resolved against the
trigger actor's immutable logical owner. Naming or wrapping a traversal therefore
moves its occurrence children with it without parsing or rewriting actor IDs.
Every occurrence has fresh traversal/collection/index-qualified capability-actor
identities, then returns through one intentional indexed-result actor to the
ordered completion consumer.

### Structured output boundary

Typed agents use the `structured-output` provider boundary; nominal `TextAnswer`
keeps direct terminal prose completion. The runtime consumes the unchanged MAG
`type_schema` descriptor and canonical `TypeSchema.to_json_schema` and
`validate_json` APIs. Draft JSON encodes the output type directly. Native
final-response schema forcing is absent for these workers.

Each activation owns a private draft and intrinsic result tools even with
`tools: []`. `write_output({new_string, old_string?, validate?})` replaces the
whole file without `old_string`, or exactly one literal match with it.
`validate` defaults false. true saves first and validates the whole resulting
file. Invalid edited JSON remains saved; failed edits leave it unchanged and do
not validate. Receipts distinguish saved/failed writes and not_requested,
valid, invalid or operational_error validation. Structured syntax diagnostics
include parser line/column and excerpts; schema diagnostics preserve all
violations. Complete receipts are persisted as retrievable output artifacts.

`submit_output({})` must be the sole tool call in its model response. It reads
and validates the current file afresh, accepts the snapshot, records completion
and emits downstream once without an extra model acknowledgment. Mixed batches
reject each submission while other permitted calls execute normally; there is
no ordered edit-plus-submit batch. Dynamic producers validate the complete
collection before emitting ordered items and one complete event, including
empty collections.

Model final prose remains recorded and receives one diagnostic system reminder
for that stop to finish the existing draft and submit. Invalid draft contents,
malformed tool arguments and missing submission have unlimited correction
rounds in the same activation. Cancellation and drain remain terminal lifecycle
controls. Genuine provider failures retain `AgentError` with `ProviderError`
and the last provider output; correction exhaustion is no longer a result.

The request-local tool definitions own this protocol: `write_output`'s
description carries the activation's result schema, and the runtime adds no
separate instruction message. Distribution role prompts need no duplicate
contract. Result tools coexist with the normal tool
catalog; conflicting tool names fail explicitly rather than shadowing.

The canonical constructor is `nefor.actors.agent`, generic over the
configuration-owned model type with public boundary
`I -> core.types.Result<AgentError, O>`. The worker takes `WorkerConfig`,
which holds the model's `AgentConfig` and an explicit `workflow_start`.
`WorkflowStart.Tool(name)` connects the executor's deferred workflow-result
output to the worker inbox and selects which calls request that reply.
`WorkflowStart.Disabled` leaves that connection out, even with `mag-apply`
in the toolset. The toolset still supplies tool access and approval policy;
`llm` takes only `AgentConfig` and does not assemble these routes.

The constructor derives its runtime entry protocol from `I`. The nominal
`ProviderInput` type denotes an already-built provider continuation; every
other type denotes a fresh typed user turn. Runtime wire strings remain factory
and lowering details and are not accepted by the MAG authoring API.

The descriptor and semantic error type identities are compiler-derived
protected params data. `mag.execute` rejects any `params_overlay` that attempts
to replace `schema` or `provider_error_type`;
accepting such an overlay would let runtime data weaken or counterfeit the type
promised by the fragment. Provider/model/history overlays remain ordinary
runtime configuration, but a run model snapshot is authoritative over the
model fields at construction. The structured-output boundary likewise protects
its compiler-derived `output_type` and `error_type`.

Both provider-boundary factories use `factories/provider-boundary.lua` for
history validation and seeding, provider correlation, tool-call transcript
normalization, cancellation, draining, and error behavior. A logical turn
starts at a non-continuation graph activation and spans any tool-result rounds
and structured correction retries. If the same live actor receives another
activation after a completed final output, that is a fresh logical turn:
the draft identity and `last_output` reset.

### Traversal verification scope

The ordinary-worker traversal integration test executes identity workers over
record, product, sum and Unit inputs, composition, fanout, sequence, `choose`,
and Result binding/error mapping. The branch cases exercise both constructors.
Lead-turn tests separately exercise agent workers with deterministic providers,
including ordered completion and retained-artifact restart. Process and worktree
factories have component coverage; they are not directly executed inside traversal
by these integration tests.

The MAG `audited_relocations` whitelist and Lua factory declarations are maintained
at separate validation boundaries. Registry tests check Lua qualification and
selected relocation contracts, not equality with the MAG whitelist. Changes to
qualification must review both declarations; do not treat those tests as an
automated cross-layer correspondence audit. Likewise, the one-import facade test
checks its shell and error-mapping examples, not completeness of the manually
maintained facade export inventory.

For the tool inspector, the executor can report a status-only `unused_tool_results`
diagnostic for a standalone `tools` batch with no consumer (including the
terminal result and dynamic operations), received slots of an incomplete batch
irreversibly dropped on kill, or a returned batch explicitly rejected by its
sole model continuation before any canonical append. The rejection follows the
executor's original firing and ordered slots, including through the stock
`tool-result` adapter; it does not look up slots by the rejecting model's call IDs.
Fanout and transforms that can change the batch do not carry this disposal authority.

The report carries an optional disposable full-output path. Reuse an absolute
producer-owned full artifact even when it is no longer readable; do not write a
summary as a substitute. Otherwise the executor writes a create-only file per
slot. These files never participate in resume. The executor's status-only
observation follows structural result transforms into the terminal arrival
and `mag.run_complete`. Only inputs with a factory-supplied observation are
projected; opaque sibling values are unchanged. The `mag.run_result` reply and
arrival artifacts still carry the real graph values.

In `provider-boundary.lua`, `deliver_input` validates the entire batch before
calling `state:append`; it does not transfer disposal authority to
`invoke_provider`. Canonical settlements may still enter a later lead request
if a delivery fails or is canceled. Neither an inspector lookup failure nor a
synthetic tool interrupt proves abandonment. In particular, the manager's
`conversation.provider.invoke.rejected` is not a terminal provider event handled
by MAG's provider bridge. That refusal path is unchanged here: feedback rejection
never sends that invoke, and refusal of an invoke after append would not prove
non-adoption. A duplicate request refusal must not cancel the existing request.
