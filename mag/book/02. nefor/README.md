# MAG inside Nefor

Nefor is a live application of MAG. Its libraries define typed graph data,
construct higher-level nodes from lower-level actors, validate the result, and
return an immutable program or delta artifact.

This section describes that application in terms of the
[core language](<../01. core/README.md>). Graphs, nodes, agents, reasoners,
worktrees, and development cycles are Nefor vocabulary implemented with MAG
values, types, functions, and artifacts.

The book-wide prelude [Reasoners Is All You Need](<../Reasoners Is All You Need.md>)
states the composition model used here.

Read the chapters in order:

1. [Nefor MAG in Five Minutes](<00. Nefor MAG in Five Minutes.md>)
2. [MAG's Place Inside Nefor](<01. MAG's Place Inside Nefor.md>)
3. [Graphs as Library Data](<02. Graphs as Library Data.md>)
4. [Hierarchical Composition](<03. Hierarchical Composition.md>)
5. [Development Workflows](<04. Development Workflows.md>)
6. [Lowering and Execution](<05. Lowering and Execution.md>)
7. [Capability Nodes](<06. Capability Nodes.md>)

Start with the quick guide, then use the chapter for the job at hand:
whole-node combinators for pipelines, named port bindings for explicit wiring,
and lowering for diagnostics and runtime behavior.

In this section, `mag` fences are standalone positive programs, `mag snippet`
fences are excerpts that need the surrounding definitions, and `mag reject:`
fences are standalone programs expected to fail with the stated diagnostic.
`cargo test -p nefor-mag --test book_examples` compiles the exact standalone
fences with the shipped library and starter configuration; it runs no workflows.
