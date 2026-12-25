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
settle a different firing. `Run::fire` in `src/run/routing.rs` writes a firing, and
`read_answer` in `src/run.rs` reads its answer.

## Lifecycle

1. **On spawn the kernel registers the actor**: id, factory, params, input and
   output ports. `mag.actor_spawned` is said here. All actors and routes of a
   modification are registered before its first message moves.
2. **Each value that comes to the actor's input fires it.** What an input of a
   product type waits for is collected on the way to it, by the `Assemble` steps
   of its routes.
3. **Before the first firing the kernel says `mag.actor_ready`.**

An actor that never fires never does anything: no side effects, no timers, no
provider handles. A tool node of an agent that never calls a tool costs nothing.
It still counts as alive, so a kill, an interrupt or the end of the run reaches
it too.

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

That entry carries `conversation_id` and `tool_call_id`. It identifies a call,
not a durable result: the inspector reads the text from that conversation, if
there is one. Standalone calls have no conversation reference;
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

`mag.actor_ready` is said once. Everything after is a
cycle of activations, and the kernel announces each one's busy window as a
pair of control-plane events (snake_case, run_id-stamped like the rest):

- `mag.actor_busy { run_id, id }` — the actor has got a firing while it had none
  open. It is doing work: an llm actor is busy for exactly its provider round,
  a run-tool actor for exactly its tool call.
- `mag.actor_idle { run_id, id, busy_ms }` — that activation's completion
  settled: the config answered it with `graph.node.done`, be it with an output or
  an error. `busy_ms` is the
  window's length.

The pair strictly alternates per actor. An actor that fires again immediately
just opens a new window — busy follows idle, never nests — and overlapping
activations extend the one open window instead of emitting a second busy.
Consumers get activity-honest state for free: busy = working, between
busy/idle = waiting (an agent loop's actors visibly take turns).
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
