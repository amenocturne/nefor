# Tests

| Command | What it runs |
| --- | --- |
| `just check default` | Formatting, lints and `just test default`. Run it before a commit. |
| `just test default` | Everything quick. The pre-push hook runs it. |
| `just test full` | Also the slow Rust tests and the built agent on a screen. CI runs it. |
| `just test rust NAME...` | Some Rust tests: `just test rust liveness openai/program -- --nocapture`. |
| `just test` | Lists the recipes for one part, such as `just test provider`. |
| `just check flows` | The built agent, used like a person does. |

To enable the repository’s Git hooks, run `just enable-hooks`. A commit checks Rust
formatting. A push checks generated `AGENTS.md` files, then runs Clippy and the default tests.

## Where a new test goes

- What a crate offers to others: in its `tests/`. Private things: in a `tests.rs` beside the code.
- Test a Lua library in its own `tests/` folder. Register each case in a Rust test that calls
  [`lua_file::run`](../executor/tests/support/lua_file.rs) with the path from the repository root.
  Each file gets a fresh Lua state. The distribution leaves these test folders out.
- Whatever starts the example agent or loads its files: in `examples/nefor-agent/tests/`. The Rust
  ones there are targets of the executor's package, whose `Cargo.toml` lists them by path.
  An installed agent doesn't have this folder.
- What `nefor` does as a whole, seen from outside: a flow in
  [`tests/flows/`](../tests/flows/README.md).
- A slow Rust test gets `test = false` in its `Cargo.toml`. A bare `cargo test` leaves it out, and
  `just test full` runs it. Nothing else has to know of it.
- A test that isn't a Cargo target gets a recipe in `just/test.just`, and is added to
  `default` there.

`tests/rust-tests.ts` builds the Rust tests once and runs several programs at a time, the slow
ones alone, because some measure time. After a failure the others still run, and the
failed ones are named at the end.

## Several test commands at a time

Cargo puts the programs into `target/debug` anew with every build, even when nothing changed. A
test that starts one at that moment fails. So build once, and tell the commands that run
beside each other not to build:

```sh
just build tests
NEFOR_TESTS_BUILT=1 just test rust liveness &
NEFOR_TESTS_BUILT=1 just check flows F-sessions
```

## Tests can't reach your terminal

A program that draws a screen can open `/dev/tty` and take over the terminal the tests
were started from, even when its output is redirected. So the recipes start every test through
`tests/run-isolated.ts`:

- The test gets a session of its own, which has no terminal.
- When its time is up it is stopped, with a list of what still ran and exit code 124. Time in
  which the machine sleeps doesn't count.
- What it leaves running is stopped too. Only a process that moved to another session, like
  the terminals that `tui-driver` opens, has to be stopped by the one that started it.

For a test command without a recipe:

```sh
bun tests/run-isolated.ts --limit 600 cargo test -p nefor-tui
```

## Without the network

Tests use no model. Cargo builds MAG’s core modules and guide into the plugin.
The only additional download is **`da`**, the command classifier. `just test full`
and `just check flows` download the release from `examples/nefor-agent/config/packages.lua`
once, check it and keep it in `~/.cache/nefor-test`. `NEFOR_TEST_REAL_DA` names
another one.

The example's tests run the real program with its real plugins, on a copy of the config. Only the model is a
script, and in some tests the classifier.
