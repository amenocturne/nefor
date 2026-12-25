# Lowering — library data to a runtime artifact

Actor-specific MAG libraries construct ordinary values containing a runtime
factory identity, explicit concrete type arguments, parameters, and semantic
ports. Semantic MAG types remain separate from runtime wire tags: libraries
choose the wire protocol and generic functions preserve their typed relations.

MAG has no graph syntax or graph-specific lowering pass. It evaluates pure,
typed library code. The shipped Nefor libraries represent capability actors,
actor-addressed ports, transformed routes and messages, and result selection as nominal data whose semantic fields contain opaque compiler
descriptors. Fixed combinators are anonymous `Transform` values; they are
never runtime definitions. The library marks the finished program as the
compilation result:

```mag
artifact(program)
```

The complete path is:

```text
namespaced modules
  -> ordinary typed node, boundary, and route values
  -> nefor.graph.Graph
  -> nefor.graph.check: does the graph start and end, and is every port served
  -> Nefor-owned nefor.mag v5 program envelope
  -> Artifact(opaque application value)
  -> runtime binding and defensive validation
```

The envelope schema lives in `mag/lib/nefor/mag.mag`; core MAG remains
schema-opaque. The envelope contains the whole graph: no executable MAG, source,
bytecode or condition is in it, and compilation retains no environment.

## Authoring layer

`nefor.graph` defines graph data and composition functions. `nefor.actors` and
`nefor.shell` are ordinary libraries that return `nefor.graph.Node` values;
there are no compiler builtins named `agent`, `bash`, `graph`, `subgraph`, or
`sink`.

A typed port records three identities:

- `endpoint`: a nominal `ActorEndpoint`; fixed transforms are not endpoints or
  runtime identities;
- `type`: a compiler-created `TypeTag<T>` witness, used by generic library
  composition and lowered to a complete canonical structural descriptor;
- `wire`: the runtime tag emitted or accepted by the implementation.

This lets an agent node expose `core.types.Result<AgentError, CodeAudit>` on the stable
`nefor.agent.Result` wire. The success type is declared with
`type_tag<CodeAudit>()`; an undeclared or misspelled semantic type fails
compilation. Compatible edges route each selected constructor directly. The
compiler neither knows what an LLM is nor invents a coercion.

Actor-specific constructors are ordinary typed functions. They select a
factory identity, make generic arguments explicit as type descriptors, and
call `nefor.graph.actor` with parameters whose type their own signature owns.
Whether the factory exists and has those ports is asked of the compiled program,
by the runtime that has the factories.

## Runtime artifact

`nefor.artifact.compile` puts the program into its envelope: capability actors,
top-level typed routes with ordered transforms, typed start messages with ordered
transforms, logical nodes, and the `StoredBoundary` of the result. Every port is
an actor endpoint. Each start message has the type of its value as `semantic_type`, and the
value itself in `content`. Lowering also gives
every exposed, unfed exact-`Unit` node input one typed bootstrap message.
Consequently any unfed `Node<Unit, T>` is a source boundary; the same node
behind an incoming edge remains dependency-driven. `result` is the
terminal `StoredBoundary`: its leaves and through flows carry transforms that
observe actor output directly. Closing a graph does not synthesize an output
actor or route.

The runtime binds each qualified factory identity to an implementation and
revalidates its concrete input/output contract as exact semantic-type/runtime-
wire pairs. Each value has to arrive with exactly the type of the
input it comes to, after the transforms of its route. The runtime
remains authoritative for typed firing, product slots, routing, lifecycle,
failure handling, and result completion.

Multi-node pipelines are full `.mag` programs: compose typed nodes through
`nefor.workflow`, connect the resulting boundary to an output, then pass a
`Graph -> Graph` function to `nefor.artifact.compile`. Each compilation
applies that function to an empty graph and validates the result for a fresh
run; it does not retrieve or mutate a stored graph.

## Module resolution

With the MAG package's `lib/` as a module root, `core/types.mag` has identity
`core.types`. Use `import core.types.{}` for qualified access. Each module
must import its dependencies directly; each evaluates once. `mag.load.module_roots` is the
complete ordered search path; ambiguous identities across roots are errors.
