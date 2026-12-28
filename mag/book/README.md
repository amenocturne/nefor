# The Nefor MAG Book

Start with [Reasoners Is All You Need](<Reasoners Is All You Need.md>) for the
small composition model used throughout the Nefor chapters: anything with a
typed context input and output can be composed as a reasoner, and a graph of
reasoners is itself a reasoner.

If you're new to the language, read [Core MAG](https://github.com/amenocturne/mag/blob/main/book/01.%20core/README.md)
for values, types, functions, modules, file inputs and artifacts.

[MAG inside Nefor](workflows/README.md) shows how to build typed graphs
and produce artifacts for the Nefor runtime. See the [complete workflows](../examples/)
for examples.

The compiler ships modules such as `core.types`. Nefor supplies
[`nefor`](../lib/) and the [example configuration](../../examples/nefor-agent/mag/lib/)
supplies `agents` and `review.inferred`. Ask the example agent to inspect
a module with `mag-inspect` to see the code behind a workflow.
