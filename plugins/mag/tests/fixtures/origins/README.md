# When should two records make one node?

An [investigation](lib/investigation.mag) is an ordinary record containing
a command. [Materialize](lib/origins.mag) takes a list of these records and
a function that builds a node for one of them. The first occurrence gets an
address such as `inspect-0`. Another reference to that same record reuses the
node. An independently made record gets its own node even if all fields match.

- [Mapped calls](mapped.mag) give two fresh UUIDs. Mapping a function that
  returns the same earlier record gives the same UUID in both slots.
- [Replacing a field](replace.mag) with its current value keeps one command.
  Replacing it with an independently made but equal record creates another.
- [Nested edits](edits.mag) change a worker's model settings while the reviewer
  retains the original worker. This example only asks MAG about the values.
- [Overlapping pairs](shared-b.mag) share B between two comparisons. Only
  the consumers are named. Wrapping the entire pairs in `node_named` would
  still give each pair its own copy of B.

The compiler supplies only `same_origin`. No identity token goes into the
records or the artifact. The helper linearly searches earlier entries, so
large lists can take quadratic work. Its addresses depend on list order.

To try this in ordinary graph construction, keep references to the original
actor descriptions in the ports. Compare the descriptions once the whole
workflow is available, before assigning addresses to actors and routes.
Today those references are strings by the time the graph is flattened.

## Run the experiment

Build the debug CLI on MAG's local `experiment/value-origins` branch.
From the Nefor worktree, use the absolute path to that MAG checkout.

```sh
MAG_EXPERIMENT=/path/to/value-origins just test rust mag_plugin_full -- --ignored --nocapture origins::
```

Only the fixture compiler uses that checkout. The tests compare the artifact
bytes with and without memoization, then run each graph with the pinned
plugin, example Lua nodes, real `uuidgen` and `printf` commands, and scripted
model replies.
