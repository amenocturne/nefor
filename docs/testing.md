# Tests

| Command | What it runs |
| --- | --- |
| `just check default` | Formatting, lints, documentation and the fast tests. Run it before a commit. |
| `just test default` | Everything that needs no feature. The pre-push hook runs it. |
| `just test full` | Also the slow Rust tests (feature `full-tests`) and the checks of the built program. |
| `just test` | Lists the recipes for one part, such as `just test provider`. |

## Where a new test goes

- What a crate offers to others: in its `tests/`. Private things: in a `tests.rs` beside the code.
- Whatever starts the example agent or loads its files: in `examples/nefor-agent/tests/`. The Rust
  ones there are targets of the executor's package, whose `Cargo.toml` lists them by path.
  An installed agent doesn't have this folder.
- What `nefor` does as a whole, seen from outside: a flow in
  [`tests/flows/`](../tests/flows/README.md).
- A slow Rust test gets `required-features = ["full-tests"]` in its `Cargo.toml`. Nothing else has to
  know of it.
- A test that isn't a Cargo target gets a recipe in `just/test.just`, and is added to
  `default` there.

`tools/run-cargo-tests.ts` builds the Rust tests once and runs several programs at a time, in
`just test full` one at a time, because some measure time. After a failure the others still run,
and the failed ones are named at the end. The `timeout` of a recipe is the limit in seconds for one program.

## Tests can't reach your terminal

A program that draws a screen can open `/dev/tty` and take over the terminal the tests
were started from, even when its output is redirected. So the recipes start every test through
`tools/run-isolated.ts`:

- The test gets a session of its own, which has no terminal.
- When its time is up it is stopped, with a list of what still ran and exit code 124. Time in
  which the machine sleeps doesn't count.
- What it leaves running is stopped too. Only a process that moved to another session, like
  the terminals that `tui-driver` opens, has to be stopped by the one that started it.

For a test command without a recipe:

```sh
bun tools/run-isolated.ts --limit 600 cargo test -p nefor-tui
```

## Without the network

Tests download nothing and use no model. Two things have to be there before:

- **`da`**, the classifier of commands. `just test full` downloads the release that
  `examples/nefor-agent/config/packages.lua` names, checks it and keeps it in
  `~/.cache/nefor-test`; `NEFOR_TEST_REAL_DA` names another one. `just check flows` takes it from
  `NEFOR_TEST_DA_BINARY`. So do the scenarios in the terminal (`just test tui-all`), which
  otherwise install it like a first start does, before their clocks run.
- **MAG**, at the commit in `config/packages.lua`, which Cargo has fetched for the build.

The example's tests run the real program with its real plugins, on a copy of the config. Only the model is a
script, and in some tests the classifier.

## A config of your own

`just test source-config <folder>` checks that the models and agents of a config still fit nefor's MAG
library. It reads only the MAG files and the models, no login, and changes nothing.
