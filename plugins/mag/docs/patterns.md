# Composition semantics for MAG-authored graphs

These are the runtime meanings behind Nefor's node combinators. They are not
workflow recipes: task-specific code chooses whichever composition preserves
the distinctions that matter.

## Parallel work

`nefor.workflow.sequence` accepts a compile-time `List<Node<I, O>>` and returns
`Node<I, List<O>>`. The supplied node order defines result order even when
actors finish out of order, and overlapping activations complete in FIFO order
per slot. An empty list compiles to an `EmptyList` transform that emits `[]`
once per input activation.

For a known list of workers use `sequence`. When a planner returns a
`DynamicList<T>`, `traverse(id, worker)` starts an independent worker per
item and returns the results in input order. See [the planner and its
workers](../../../mag/examples/05-dynamic-workflow.mag).

## Products and ADTs

A product input such as `(A, B)` fires only after every occurrence arrives.
Slots bind to sender edges, so `(Finding, Finding)` from two producers keeps
the occurrences distinct. `fanout` and `parallel` construct common product
shapes.

A nominal ADT arrives as one complete owner value. `branch` has a case with a
node for each constructor, and gives the payload to the node of the constructor
that arrived. When two paths carry the same payload type but different meanings,
distinct constructors such as `Approved(Review)` and `NeedChanges(Review)` keep
that reason visible to validation.

The fixed combinators behind these shapes are compile-time transforms —
`Unit`, `Project`, `Pack`, `Unpack`, `Assemble`, and `EmptyList` — carried by
boundaries, routes, and messages. They never become runtime actors. `Assemble`
cohorts belong to the destination and structural path and use one FIFO per
explicit slot, so equal-typed product/list positions retain their authored
meaning.

## Ordering without data

A `Unit` step on a route turns any value into `Unit`. An edge with one expresses
sequencing without pretending that the downstream node consumes the upstream
result. `nefor.workflow.*>` is the standard keep-right composition: it discards the
left value, waits for successful completion, and runs a `Node<Unit, O>`.

## Errors as values

Agent results include `AgentError`. Process nodes return a `ProcessResult` with
a termination of `ProcessExited`, `ProcessSignaled` or `ProcessTimedOut`. A timeout
keeps the command’s partial output and the other steps can still finish.
`by_exit_code` routes unlisted codes, signals and timeouts to its `otherwise`
constructor. A workflow can use `branch` to decide what to retry.

`repeat` runs a node again with each `Left` it gives, until it gives a `Right` or
its retries are used up. Unhandled factory failures instead escalate to
`mag.run_failed`: execution escaped the typed business model.

## Cycles and absence

Cycles are ordinary graph topology. Their termination must be visible in typed
exits or in a finite runtime actor such as the counter of `repeat`; an
unrestricted feedback edge, or `repeat` without a limit, may never terminate.

There is no implicit "fire when X did not happen." Absence becomes positive
data produced by a timeout, failure, or another actor whose result can be
composed normally.
