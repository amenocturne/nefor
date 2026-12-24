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


## Factories

A declaration associates a factory identity with its typed ports, parameters
and approval rules. Structural nodes run in the kernel. All other declarations
name a message kind in `run.send`. The config actor for that kind answers
with `graph.node.done`, naming the run, node and firing. A late answer cannot
settle a different firing. See `src/graph/run/external.rs` for the wire format.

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
   slot holds one. Partial inputs queue in the machine.
3. **The first firing marks the actor ready.** The kernel emits `mag.actor_ready`
   before sending that firing.
   Later activations reuse the instance.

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

MAG publishes execution facts. The config decides which facts its actors use.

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
ID. A `generic-tool.ToolHandle` arrival instead names the `executor` and its
`firing_id`; its results keep input slot order. In either case, use the run
and firing IDs to find the executor's `mag.firing`, then follow its input
arrival ID to the calls, a `nefor.tools.ToolCalls` (a model's are inside its
`nefor.llm.TurnOutput`), and take the call with the same one-based `index`. Its
`caller` says whether a model asked, and in which conversation.

That entry carries `conversation_id` and `tool_call_id` for the existing
`conversation.tool_result.request` when the inspector opens a row. It
identifies a call, not a durable result: the conversation reply determines
whether text is available. Standalone calls have no conversation reference;
provider-native and request-local settlements do not become executor slots.
An inbox passes the handle on inside its own decision, so an inspector finds
the same slots there. No arrival contains the final allocated text used for
display.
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
  settled: the config answered it with `graph.node.done`. Failed settles emit idle
  too (alongside the failure's own routing/escalation). `busy_ms` is the
  window's length.

The pair strictly alternates per actor. An actor that fires again immediately
just opens a new window — busy follows idle, never nests — and overlapping
activations extend the one open window instead of emitting a second busy.
Consumers get activity-honest state for free: busy = working, between
busy/idle = constructed but idle (an agent loop's actors visibly take turns).
The cost is two events per activation — accepted; the session log already
carries per-round provider traffic, which dwarfs this.

## Model turns

The example config implements both prose and typed answers in
`examples/nefor-agent/nodes/`. Typed turns keep a draft across requests.
The config asks the runtime for the JSON schema or for validation of draft
source with `mag.schema`. The reply is `mag.schema_result`.

Each assignment owns a private draft and intrinsic result tools even with
`tools: []`. `write_output({new_string, old_string?, validate?})` replaces the
whole file without `old_string`, or exactly one literal match with it.
`validate` defaults false. true saves first and validates the whole resulting
file. Invalid edited JSON remains saved; failed edits leave it unchanged and do
not validate. Receipts distinguish saved/failed writes and not_requested,
valid, invalid or operational_error validation. Structured syntax diagnostics
include parser line/column and excerpts; schema diagnostics preserve all
violations. Complete receipts are persisted as retrievable output artifacts.

A successful `submit_output` finishes the turn with the validated value.
