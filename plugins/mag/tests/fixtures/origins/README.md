# When do two references share work?

- [Overlapping pairs](shared-b.mag) put the entire comparisons under
  `node_named("ab", ...)` and `node_named("bc", ...)`. The command B runs
  once. Both comparisons receive its output.
- [Mapped calls](mapped.mag) give two fresh UUIDs. Mapping a function that
  returns the same earlier command gives the same UUID in both slots.
- [Replacing a field](replace.mag) first edits a record and then uses
  [materialize](lib/origins.mag) to create a command per distinct origin.
  Keeping a field keeps the command. An independently made but equal record
  creates another.
- [Nested edits](edits.mag) change a worker's model settings while the reviewer
  retains the original worker. This example only asks MAG about the values.

A declaration is a record. The compiler supplies `same_origin`, and the graph
library assigns addresses when it knows all uses. Only addresses survive in
the artifact. An actor can receive several messages on different routes. Its
state belongs to that one actor, so build a fresh agent for each independent
conversation.

## Run the tests

`just test rust mag_plugin_full -- origins::` compiles each fixture twice
with the same MAG library as the plugin, once with memoization disabled.
The tests compare the artifact bytes and run the workflows using the
example Lua nodes, real `uuidgen` and `printf` commands, and scripted model replies.
