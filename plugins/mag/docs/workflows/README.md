# Writing workflows in MAG

Start with [Nefor MAG in Five Minutes](00.%20Nefor%20MAG%20in%20Five%20Minutes.md)
to run a command and build up to a development workflow.
[Reasoners Is All You Need](Reasoners%20Is%20All%20You%20Need.md) explains
why you can use a workflow anywhere you could use a single node.

The [MAG compiler](https://github.com/amenocturne/mag) supplies the language
and core modules such as `core.types`. The [workflow library](../../lib/)
provides `nefor`. The [example agent](../../../../examples/nefor-agent/mag/lib/)
adds `agents` and `review.inferred`. Use `mag-inspect` in that agent to read the
modules it can import.

## Guides

1. [Nefor MAG in Five Minutes](00.%20Nefor%20MAG%20in%20Five%20Minutes.md)
2. [MAG's Place Inside Nefor](01.%20MAG's%20Place%20Inside%20Nefor.md)
3. [Graphs as Library Data](02.%20Graphs%20as%20Library%20Data.md)
4. [Hierarchical Composition](03.%20Hierarchical%20Composition.md)
5. [Development Workflows](04.%20Development%20Workflows.md)
6. [Lowering and Execution](05.%20Lowering%20and%20Execution.md)
7. [Capability Nodes](06.%20Capability%20Nodes.md)
8. [Inside the Library](07.%20Inside%20the%20Library.md)

See the complete examples for [parallel workers](../../examples/parallel-workers.mag)
and [workers created from a runtime list](../../examples/dynamic-workflow.mag).
