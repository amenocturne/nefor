# IR — graph modifications

## Factory specialization as ordinary data

Lowered actors contain `factory` and `type_arguments` fields authored by
ordinary actor-specific MAG functions. `type_arguments` is empty for a
non-generic factory and contains concrete structural type descriptors for a
generic factory. The runtime checks identity, arity, registry scheme
instantiation, semantic endpoints, and fixed wire tags before spawning
anything. Routes from a new actor to one that exists are checked together with
the new actors.

The artifact carries version-4 semantic type nodes directly: primitives,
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
  "version": 4,
  "kind": "program",
  "program": {
    "initial": {
      "actors": [
        { "id": "answer", "factory": "nefor.factory.llm", "params": {} }
      ],
      "routes": [],
      "messages": [],
      "kills": [],
      "nodes": [{ "path": ["answer"], "members": ["answer"] }],
      "result": {
        "from": {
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
    },
    "operations": []
  }
}
```

A delta uses the same format/version with `kind: "delta"` and a `delta`
payload. It has no result boundary or operations. The core compiler remains
schema-opaque.

Fields typed as MAG `PackedValue` cross this immutable boundary as
`{"$mag":"packed-value","value":...}`. The plugin removes exactly that outer
compiler-owned envelope at the declared actor-param, message-content, capture,
and template positions. It never recursively interprets the payload, so a
packed nominal value with fields such as `{"type":"sha256:...","value":...}` remains data.

Template message content has the separate nominal `TemplatePayload` boundary:
`{"constructor":"Static","value":{"$mag":"packed-value","value":...}}`
retains `Static` and unpacks only its payload;
`{"constructor":"Expression","value":"expression-id"}` retains the reference
without unpacking or evaluating it. Unknown constructors and malformed payloads
are rejected. An overlay of params changes a copy, so the immutable program
stays as it is. User data that looks like a constructor or
another packed envelope remains data.

`factory` is the qualified registry identity and `type_arguments` supplies its
concrete generic specialization. The plugin passes both fields through
unchanged; the kernel validates them before applying the modification.

The registry snapshot is plain immutable data. Each entry carries `identity`,
the parameter schema, and a `type_scheme` containing explicit variables plus
input and output contracts. Runtime constructors never cross this boundary.

`result.from` is a typed `StoredBoundary`, not an endpoint. The kernel validates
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

Execution and apply are distinct closed boundaries. `mag.execute` accepts only
a version-4 program envelope; `mag.apply` accepts only a version-4 delta
envelope. Raw unversioned modifications and crossed envelope kinds are rejected
before application. A program can carry only the version-4
`InstantiateDeltaTemplate` operation and its closed expression vocabulary; it
cannot carry source, bytecode, arbitrary MAG functions, or a general runtime
expression language.

The concrete modification remains the data the kernel folds. It is minimal and
contains only kernel operations and topology definitions; the declarative operation schema stays in the
Nefor MAG envelope.

## The modification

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
      "semantic_type_id": "sha256:...",
      "content": {}
    }
  ],
  "kills": ["..."],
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
  representation. Template messages use this shape as well.
- `kills` — actor ids to remove; fixed transforms have no ids to kill.
- `nodes` — presentation-only logical hierarchy. Parent paths must exist,
  complete paths are unique, and every actor in a declaring modification has
  exactly one logical owner. Dots in actor ids have no hierarchy semantics.

A program's `initial` modification additionally has one `result` containing a
`StoredBoundary` of actor-output leaves and through flows. A delta has neither a
result boundary nor operations. Declarative operations are siblings of
`initial` in the program envelope, not fields in a concrete modification.

The ordered transform constructors are deliberately small: `Unit` turns any
successful input into `Unit`; `Project` selects a product index; `Pack` and
`Unpack` cross one nominal ADT constructor; `Assemble` contributes one explicit
slot to a destination-owned FIFO cohort; and `EmptyList` supplies the empty
fixed-list result. The same representation is used on actor routes, initial
messages, template routes/messages, and result-boundary leaves/flows.

Consumers reconstruct the recursive presentation tree from flat paths.
Deterministic best-effort route order affects display only, never firing,
routing, or scheduling.

## The fold

Runtime state is a graph; the initial state is NullGraph — empty. Executing a
program registers its immutable operations and applies its initial modification.
Later modifications come from explicit control-plane delta application or
`InstantiateDeltaTemplate` operation firing:

```
Graph(0)   = NullGraph
Graph(n+1) = apply(Graph(n), validate(modification(n)))
```

Each capability actor is treated as a function: the kernel fires its input message,
and the actor is a black box until it returns its output. The output follows
actor routes after applying their ordered transforms; fixed transforms reshape
values without constructing capability actors. The runtime operates over
nothing but modifications — running a workflow _is_ this fold.

## Running a program — registration, then lazy firing

Program start is one fold application, no barrier. An operation materializes a
concrete delta: it may spawn, send, kill, and route against actors already live
in the run, but has no result boundary or nested operations. Applying a
modification:

1. **Install** every route and register every actor. All inputs are known before
   any message moves. `mag.actor_spawned` is said per actor.
2. **Kill** the actors in `kills`.
3. **Deliver** the messages. Each message that comes to an actor fires it. A
   structural node answers at once, so its outputs go on before the next message
   is delivered; any other node's firing goes to the config, which answers
   later.

There is no ready barrier and no readiness deadline: an actor that never fires
does nothing (actor-model.md, Lifecycle).

## Run contexts — concurrent runs

Runs are concurrent. Each `mag.execute` gets a graph, actors and open firings of
its own, which are dropped when the run ends. Ids are freely reusable across
runs, and routes and sends resolve within one run only.

- **Every kernel→control-plane event carries `run_id`** — `mag.run_started`,
  `mag.nodes_declared`, `mag.actor_spawned/ready/killed`,
  `mag.modification_applied/rejected/noop`, `mag.run_complete`,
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
is a status-typed route (`mag.Unit`, failure variants), consumed like any
other input.

Dependencies use the same language: "A depends on C finishing" is the edge
`C -> A` carrying `mag.Unit` — an informationless payload whose sole purpose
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
- **`mag.Unit` is kernel-emitted.** An actor whose node type declares the output
  `mag.Unit` says it whenever it has answered. The node never returns it and does
  not know that something depends on it.
- **Failures are values.** A node answers with an ordinary output for what can go
  wrong in its work. A `graph.node.done` with an `error` instead of an output is
  for what nobody expected, and it fails the run.
- There is deliberately no "fire when X did _not_ happen" — absence is
  expressed as a timeout or a value that says so, never a negative predicate.

## Application semantics

- **Serialized and atomic.** Modifications apply one at a time within a run;
  the graph never sees half of one. Concurrent runs interleave at whole-
  modification granularity — each run's fold is its own (Run contexts above).
- **Arrival order is a race, by design.** Nodes complete at their own pace;
  which modification applies first is timing. The race is a feature: spawn
  several agents on the same job with different approaches, and whichever
  control-plane modification applies first wins.
- **First-applied wins.** An answer counts only while its actor lives and the
  firing is open. A node killed between its answer and the time that MAG reads it
  has that output voided.
- **An id is used once.** Every id moves never-existed → alive → dead. An actor
  with the id of another, alive or dead, rejects the modification. A kill of an id
  that is dead or never existed changes nothing, and `mag.modification_noop` says
  so. A message or a route to an actor that is dead leads nowhere.
- **Every modification is checked before anything of it is applied**: the ports
  of each actor against its node type, that every route and message goes from
  and to a port that exists, that its steps make the type of the input, and that
  every new actor has one logical node. A modification that does not pass changes
  nothing. In a `mag.execute` that means `mag.error` and no run; in a `mag.apply`
  an answer with the error, and the run goes on.

## Terminal run results

Every canonical `mag.run_result` carries `duration_ms`, a nonnegative integer
measured by the MAG runtime's per-execution monotonic clock. Measurement starts
immediately before the accepted run enters `begin_run`, spans its initial
program and every later apply or capability wait, and freezes once when the run
settles completed, failed, or killed. An execute rejected before a context is
created receives `mag.error` without `duration_ms`, including rejection of an
already-live run ID. Preflight does not fire the graph or change incumbent runs.

For routed `read_image` results, the raw terminal carries an `image_references`
array. Each entry names a path relative to `result` (object keys and one-based
array indices), the occurrence token of the prior canonical `action.result`,
and the MAG capability and tool call IDs. The image bytes are not repeated on
the terminal. The token must occur once in the prior log, and its action
request and source reply must match the terminal invocation. The ordinary
route also requires the gate relay; the ordered file-approval route instead
binds MAG's subscribed file dispatch to the direct source result.

To obtain the ordinary typed result, call
`require("libs.mag-run-result").read(rows, terminal_index)` with the one-based
index of the original broadcast `mag.run_result`. To read an individual
image, call `require("libs.action-image").read(rows, before, reference)` with
the exclusive one-based bound (use `#rows + 1` for the whole prefix).

Pass an exact ordered bus prefix, or the decoded original JSONL rows in
file order. Keep positional fields (`origin`, `target`, and `payload`) and
replay controls; do not pass decoded envelopes alone or a filtered event
list. Evidence comes from broadcast step events (no `target`). Copies inside
matching cooperative replay chunks are not evidence; fresh rows between
chunks and originals seeded at cold startup are. A replay-only bus without
the original evidence is not a substitute for the session log.

The sessions actor records a `producer_id` on `sessions.session_start`. It
stays fixed across reopens in the same engine and changes for a new engine.
This scopes recycled local action, route and capability IDs without cutting
an in-flight invocation at a resume marker. An unmarked prefix is one
producer scope; readers do not infer missing process boundaries from older
opening markers.

The readers return detached values or `nil, error` for missing, ambiguous,
forward, or mismatched references. The terminal reader preserves the result
type, correlation, and status and also accepts legacy inline results.
Neither reader emits messages, opens the image, or runs
the tool again.

## Bootstrap failure and modification rejection

A program that has passed its check can still fail while its first messages are
delivered. That is the failed `mag.run_result` of a run that has started.

A modification rejected by the mid-run fold emits `mag.modification_rejected` and replies
with `mag.applied { ok = false, error = ... }`. The active run normally remains
live unless an independent completion, failure, or kill settles it.

## Declarative operations are closed data

Version 4 defines one operation: `InstantiateDeltaTemplate`. It subscribes to a
concrete typed source output, captures immutable values, and materializes an
actor-only delta template from exactly five expression forms: `Trigger`,
`Capture`, `Field`, `IntToDecimalString`, and `ConcatStrings`. Template routes
and messages retain ordered fixed transforms; no transform is a template entity
or reference target.

Each run registers its ordered operation list before initial application. A
matching canonical output contributes one trigger occurrence to a run-local
FIFO. The kernel evaluates that occurrence against the exact emitted value,
fills in the template, checks the resulting delta, and applies it atomically. Synchronous nested
emissions append work to the same FIFO rather than re-entering the fold.
Terminal success waits for the FIFO to become quiescent, and an operation
failure defeats a success that raced ahead of it.

The representation is intentionally not extensible at runtime. There is no
general AST, arbitrary object construction, condition, loop, source/bytecode,
post-compilation function application, or artifact cache. Adding another
operation or expression form is a versioned contract change, not dynamic code
loading.

## Kernel operations

Three operations, all environment-side. Modifications reach them through
`actors`, `kills`, and `messages`; the control plane reaches them directly.
Actors reach none of them — an actor receives messages and emits messages,
nothing else.

| Op                           | Meaning                                                                                                                                                                    |
| ---------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `spawn(id, factory, params)` | Register the actor. Its node type says who does its work                                                                                                                    |
| `kill(id)`                   | Unilateral removal: nothing more comes to the actor or from it, and a node of the config is told to cancel. See actor-model.md                                              |
| `send(id, message)`          | Deliver one message to one instance                                                                                                                                        |

A signal is not a fourth operation: `mag.signal_node` passes a message on to a
node, without a firing.

## Division of responsibility

| Concern                                                                                                                                  | Owner                           |
| ---------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------- |
| Parsing, compilation, semantic descriptor/protocol helpers, immutable-envelope validation                                                | Rust host / MAG evaluator       |
| Operation preflight, expression evaluation, template materialization/relocation, the atomic fold, firing, routing, lifecycle, settlement | Kernel (this plugin)            |
| What an actor actually does with a message                                                                                               | The factory, entirely           |
| Capability quirks (provider protocols, aborts)                                                                                           | The capability plugin's own API |

### Named host ports

A composition can start a program once and deliver typed values to that live
run without producing new artifacts. The initial graph declares the names
with `nefor.host.input<T>(node_id, name)` and
`nefor.host.outcome<T>(node_id, name)`. Both relay `Packet<T>` (the product
`(Int, T)`). The outcome additionally publishes the packet to the host. The
ordinary graph still has one result boundary; an outcome does not settle it.
The artifact must declare each host relay's input and output endpoints on the
relay's own actor, even if a different actor has the same packet type.
Connect input relays into the graph as ordinary nodes, including an authored
bootstrap path for graph validation; an authored bootstrap can use occurrence
zero, which is not valid for host delivery.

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
binding are rejected. Host input is not a delta or replay log.

For a live text model, `nefor.llm.live_text_model` accepts an explicit
`nefor.turn.TurnStart` at `begin`. It uses that turn's canonical identity,
prompt provenance, and generation selection for the entire model/tool round.
Typed steering and cancellation refer to that turn, not just the run. The
`report` output carries the occurrence from `Begin`; an error reported there
fails the conversation turn without terminating the graph. The host still
needs to wait for canonical settlement and delivery reconciliation before
starting a new turn. See `tests/fixtures/lead-turn/live-model-host.mag` in the
MAG plugin for a graph using this with the generic host ports.
