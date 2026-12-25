# IR — the program

## Factory specialization as ordinary data

Lowered actors contain `factory` and `type_arguments` fields authored by
ordinary actor-specific MAG functions. `type_arguments` is empty for a
non-generic factory and contains concrete structural type descriptors for a
generic factory. The runtime checks identity, arity, registry scheme
instantiation, semantic endpoints, and fixed wire tags before spawning
anything.

The artifact carries semantic type nodes directly: primitives,
qualified nominal applications with their concrete substituted bodies, lists,
maps, ADTs, and ordered products. A named type body may encode its owned fields
as a `record` object, but no standalone record descriptor is valid.
Registry schemes use the same representation plus explicit variables. The JSON
of a type is canonical, so two types are the same exactly when their JSON is; the
runtime puts concrete arguments in place of the variables and compares.
Functions, type tags, artifacts, empty-list placeholders, and unresolved
variables cannot enter a concrete type descriptor.

Registry semantic endpoints are declared as `{wire, type}` pairs. Validation
checks each instantiated pair, so matching the set of wires and the set of
ADT constructors independently is insufficient: swapping two ADT types between
their wires rejects before any actor is spawned.
Registration first requires the semantic input/output wire sets to exactly
match the factory's runtime shapes. Every actor carries `type_arguments`; the
executor registry remains authoritative even when the actor came from compiled
MAG.

## Host artifact boundary

MAG serializes the value passed to `artifact` without imposing an envelope.
Nefor's MAG library owns an explicit versioned application envelope:

```json
{
  "format": "nefor.mag",
  "version": 5,
  "program": {
    "actors": [
      { "id": "answer", "factory": "nefor.factory.llm", "params": {} }
    ],
    "routes": [],
    "messages": [],
    "nodes": [{ "path": ["answer"], "members": ["answer"] }],
    "result": {
      "type": {},
      "type_id": "sha256:...",
      "leaves": [
        {
          "port": {
            "endpoint": {
              "constructor": "ActorEndpoint",
              "value": { "id": "answer" }
            },
            "wire": "nefor.agent.Result",
            "type": {},
            "type_id": "sha256:..."
          },
          "steps": []
        }
      ],
      "through": []
    }
  }
}
```

The core compiler remains schema-opaque.

Fields typed as MAG `PackedValue` cross this immutable boundary as
`{"$mag":"packed-value","value":...}`. The plugin removes exactly that outer
compiler-owned envelope of actor params and message contents. It never recursively interprets the payload, so a
packed nominal value with fields such as `{"type":"sha256:...","value":...}` remains data.

An overlay of params changes a copy, so the immutable program stays as it is. User
data that looks like a constructor or another packed envelope remains data.

`factory` is the qualified registry identity and `type_arguments` supplies its
concrete generic specialization.

The registry snapshot is plain immutable data. Each entry carries `identity`,
the parameter schema, and a `type_scheme` containing explicit variables plus
input and output contracts. Runtime constructors never cross this boundary.

`result` is a typed `StoredBoundary`, not an endpoint. The kernel validates
each actor-output leaf and its ordered steps, plus each through flow. When a
selected output is emitted, the kernel applies those steps and completes the run
with the value; no sink or output actor is synthesized.

`mag.load` resolves only against `source_dir` unless the request supplies
`module_roots`. That optional array is passed to MAG as the complete ordered
module search path. Absolute roots are accepted as explicit host inputs;
relative roots resolve beneath `source_dir` and may not escape it. The plugin
does not infer library locations from its installation or configuration.

MAG is a compilation language for the runtime hosted by this plugin. Each
`mag.load` request parses and evaluates the supplied source in a fresh compiler
session, checks that the resulting program can run, and returns the exact
immutable envelope with its content hash. No source environment, cache entry, or callable function
handle survives compilation.

`mag.execute` accepts only this envelope, and only of this version. It has nothing
in it that is evaluated later: no source, no bytecode, no expression.

## The program

```json
{
  "actors": [{ "id": "...", "factory": "...", "params": {} }],
  "routes": [
    {
      "from": { "endpoint": {}, "wire": "..." },
      "to": { "endpoint": {}, "wire": "..." },
      "transforms": [{ "constructor": "Project", "value": { "index": 0 } }]
    }
  ],
  "messages": [
    {
      "to": { "endpoint": {}, "wire": "..." },
      "transforms": [{ "constructor": "Unit", "value": {} }],
      "semantic_type": {},
      "content": {}
    }
  ],
  "nodes": [
    { "path": ["stage"], "members": [] },
    { "path": ["stage", "agent"], "members": ["agent.llm"] }
  ]
}
```

- `actors` — capability instances to spawn: resolved factory, params, typed
  input/output ports, and opaque runtime id. Actors are the only runtime rows
  and do not own topology routes.
- `routes` — kernel-owned typed wiring between actor endpoints. Each route
  carries an ordered `Transform` list; `Assemble` steps key destination-owned
  FIFO cohorts by structural path and explicit slot.
- `messages` — typed sends to actor ports with the same ordered transform
  representation.
- `nodes` — presentation-only logical hierarchy. Parent paths must exist,
  complete paths are unique, and every actor has exactly one logical owner. Dots
  in actor ids have no hierarchy semantics.
- `result` — a `StoredBoundary` of actor-output leaves and through flows: what
  the run gives back.

The ordered transform constructors are deliberately small: `Unit` turns any
successful input into `Unit`; `Project` selects a product index; `Pack` and
`Unpack` cross one nominal ADT constructor; `Assemble` contributes one explicit
slot to a destination-owned FIFO cohort; and `EmptyList` supplies the empty
fixed-list result. The same representation is used on actor routes, start
messages, and result-boundary leaves/flows.

Consumers reconstruct the recursive presentation tree from flat paths.
Deterministic best-effort route order affects display only, never firing,
routing, or scheduling.

## Running a program

The actors and routes of a run are those of its program from beginning to end.
Nothing adds one or takes one away; what reaches a run while it goes on are
values (through its host ports), signals to its nodes, and requests to stop.

Each capability actor is treated as a function: the kernel fires its input message,
and the actor is a black box until it returns its output. The output follows
actor routes after applying their ordered transforms; fixed transforms reshape
values without constructing capability actors.

A program is checked as a whole before anything of it happens: the ports of each
actor against its node type, that every route and message goes from and to a port
that exists, that its steps make the type of the input, and that every actor has
one logical node. A program that does not pass gives `mag.error` and no run. Then:

1. Every actor is registered; `mag.actor_spawned` is said per actor.
2. The messages are delivered. Each message that comes to an actor fires it. A
   structural node answers at once, so its outputs go on before the next message
   is delivered; any other node's firing goes to the config, which answers
   later.

There is no ready barrier and no readiness deadline: an actor that never fires
does nothing (actor-model.md, Lifecycle).

A program that has passed its check can still fail while its first messages are
delivered. That is the failed `mag.run_result` of a run that has started.

## Run contexts — concurrent runs

Runs are concurrent. Each `mag.execute` gets a graph, actors and open firings of
its own, which are dropped when the run ends. Ids are freely reusable across
runs, and routes and sends resolve within one run only.

- **Every kernel→control-plane event carries `run_id`** — `mag.run_started`,
  `mag.nodes_declared`, `mag.actor_spawned/ready/killed`, `mag.run_complete`,
  `mag.run_failed` — so consumers key overlapping runs apart.
- **Scope.** Two runs of the same program have the same actor ids, so each run has
  a token `r<K>`, never used twice by one process. `mag.run_started` and the
  `context` of every firing carry it, and nodes put it into the ids that they
  make for the shared bus. Those strings are opaque downstream: consumers match
  them exactly and never parse them.
- **Kill semantics are per run.** The end of a run kills its live actors: each
  node of the config gets `graph.node.cancel` with `reason: "retired"`. Other
  runs are untouched.

## Firing — when an actor activates

An actor activates when its declared input contract is satisfied. Firing is a
type fact, symmetric to routing: output types decide where results go, input
types decide when the actor runs.

| Input contract       | Fires                                                                            |
| -------------------- | -------------------------------------------------------------------------------- |
| single type `A`      | per message — every arriving `A` is one activation                               |
| nominal ADT `Choice` | per message — each complete owner value is one activation                        |
| product `(A, B)`     | on all — `Assemble` steps collect the components into one value                    |

Dataflow subsumes dependency: if `A -> B` carries data, B structurally cannot
fire before A's output arrives. There is no separate dependency graph in the
IR — the authoring layer may present dataflow and firing constraints as two
views, but both lower to routes plus input contracts. Ordering without data
is a route whose steps make `Unit` of the value, consumed like any other input.

Dependencies use the same language: "A depends on C finishing" is the edge
`C -> A` with a `Unit` step — an informationless payload whose sole purpose
is to encode the ordering. No second vocabulary exists.

The shipped process and shell libraries lean on exactly this algebra: each
actor has an exact `Unit` input. An unfed node receives the graph's one automatic root
activation; placing the same node behind an incoming `Unit` route suppresses
that bootstrap and makes it dependency-driven. No second pipe or sequencing
rule is required.

- **Assembly identity is destination plus structural path plus slot.** An
  `Assemble` transform creates a destination-owned cohort keyed by the concrete
  actor destination and `Assembly.path`. The cohort owns one FIFO per explicit
  slot; a complete activation consumes one value from each slot in slot order.
  Thus `(Unit, Unit)` from two upstreams — or `(Findings, Findings)` from two
  explorers — remains unambiguous, and one producer can feed distinct slots.
  Two completions from one sender fill the same slot twice, never another slot.
  Incomplete cohorts do not activate an actor or fabricate completion.
- **`Unit` is made on the way.** The node that others wait for says its ordinary
  output, and does not know that something only waits for it.
- **An answer is a list.** `graph.node.done` has `outputs: [{wire, value}, …]`, and
  its values are routed in this order. The list is empty when the graph has nothing to
  do because of the firing. All values are checked before the first is routed.
- **Failures are values.** A node answers with an ordinary output for what can go
  wrong in its work. A `graph.node.done` with an `error` instead of `outputs` is
  for what nobody expected, and it fails the run.
- There is deliberately no "fire when X did _not_ happen" — absence is
  expressed as a timeout or a value that says so, never a negative predicate.

## Order

- **One value at a time.** A run handles each answer with all that follows from it
  before it takes the next. Runs interleave between answers.
- **Which node answers first is a race, by design.** Start several agents on the
  same job with different approaches, and the first value that comes to the
  result ends the run.
- **An answer counts only while its firing is open.** After the end of the run it
  changes nothing.

## Terminal run results

Every canonical `mag.run_result` carries `duration_ms`, a nonnegative integer
measured by the MAG runtime's per-execution monotonic clock. Measurement starts
immediately before the accepted run begins, spans every wait for a capability,
and freezes once when the run
settles completed, failed, or killed. An execute rejected before a context is
created receives `mag.error` without `duration_ms`, including rejection of an
already-live run ID. Preflight does not fire the graph or change incumbent runs.

The bytes of an image are in a session once, in the `action.result` of the tool that read
it. That row also has the image's name, `image_occurrence`. A result has the image without
its bytes, as `{ "type": "media", "media_type", "filename", "occurrence" }`, and `occurrence`
is that name.

## Signals

`mag.signal_node` passes a message on to a node, without a firing. The end of a
run removes all of its actors at once: nothing more comes to them or from them,
and a node of the config is told to cancel. See actor-model.md.

## Division of responsibility

| Concern                                                                                   | Owner                           |
| ----------------------------------------------------------------------------------------- | ------------------------------- |
| Parsing, compilation, semantic descriptor/protocol helpers, immutable-envelope validation | Rust host / MAG evaluator       |
| Checking the program, firing, routing, lifecycle, settlement                              | Kernel (this plugin)            |
| What an actor actually does with a message                                                | The factory, entirely           |
| Capability quirks (provider protocols, aborts)                                            | The capability plugin's own API |

### Named host ports

A composition can start a program once and deliver typed values to that live
run without producing new artifacts. The program declares the names
with `nefor.host.input<T>(node_id, name)` and
`nefor.host.outcome<T>(node_id, name)`. Both have to do with a `Packet<T>` (the
product `(Int, T)`). An input gives what the host sends, so it needs no edge before
it. A packet that comes to an outcome is told to the host and leaves the graph there,
so an outcome gives nothing. The ordinary graph still has one result boundary; an
outcome does not settle it. The artifact must declare the endpoints of each such node
on its own actor, even if a different actor has the same packet type.

The composition supplies a fresh non-empty `host_binding` with `mag.execute`
and retains it alongside `session_id` and `run_id`. It routes `mag.host.input`
with those three fields, a unique request `id`, the declared `port` name, and a
`packet` object containing `occurrence` and `value`. This binding fences run
incarnations; it is not sender identity or a permission grant. Composition
routing determines who can send. There is one contiguous occurrence sequence
per run, starting at one across all its input ports. Invalid, stale and
duplicate packets do not advance the sequence or fire the graph.

A successful host input produces no receipt. `mag.host.rejected` reports a
rejected input by `run_id` and `in_reply_to`, with an `error`. Compositions
advance the occurrence on send and reconcile rejected commands by request ID
before reusing an occurrence. `mag.host.outcome`
reports `session_id`, `run_id`, `host_binding`, the outcome `port`, the packet
and its MAG product `semantic_type` and `semantic_type_id`. The graph explicitly
carries the occurrence in its outputs; it may report more than one observation
for an occurrence. `mag.run_result` remains the terminal reply for an execute
that began a run. After termination, deliveries to the old
binding are rejected. Host input is not a replay log.

For a live text model, `nefor.llm.live_text_model` accepts an explicit
`nefor.turn.TurnStart` at `begin`. It uses that turn's canonical identity,
prompt provenance, and generation selection for the entire model/tool round.
Typed steering and cancellation refer to that turn, not just the run. The
`report` output carries the occurrence from `Begin`; an error reported there
fails the conversation turn without terminating the graph. The host still
needs to wait for canonical settlement and delivery reconciliation before
starting a new turn. See `tests/fixtures/lead-turn/live-model-host.mag` in the
MAG plugin for a graph using this with the generic host ports.
