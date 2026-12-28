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

## Run the experiment

Use a disposable Nefor checkout of this branch. The local Cargo override,
lockfile and example pin belong to this checkout only. Leave those changes
out of commits. Build the MAG CLI with `just build` at commit `30da454` in the
`feature/compiler-inspection` checkout first.

```sh
export MAG_EXPERIMENT=/absolute/path/to/your/mag-worktrees/compiler-inspection
export NEFOR_TEST_MAG_DIR="$MAG_EXPERIMENT"
repo=$(git -C "$MAG_EXPERIMENT" rev-parse --path-format=absolute --git-common-dir)
rev=$(git -C "$MAG_EXPERIMENT" rev-parse HEAD)
mkdir -p .cargo
printf '[patch."https://github.com/amenocturne/mag.git"]\nmag = { git = "file://%s", rev = "%s" }\n' "$(dirname "$repo")" "$rev" > .cargo/config.toml
sed -i.bak "s/^local mag_commit = .*/local mag_commit = \"$rev\"/" examples/nefor-agent/config/packages.lua
cargo metadata --format-version 1 --filter-platform "$(rustc --print host-tuple)" > /dev/null
just test rust mag_plugin_full -- --ignored --nocapture origins::
just test rust mag_plugin_full -- graphs:: derive:: traversal:: turns::sharing_a_traversal turns::scoped_agents
just check default
```

The opt-in tests compare the artifact bytes with and without memoization,
then run each graph with the plugin, example Lua nodes, real `uuidgen` and
`printf` commands, and scripted model replies.
