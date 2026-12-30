# Development commands

`just agents` rebuilds root `AGENTS.md` (from [the Zen](zen.md), [working instructions](agent-instructions.md),
[design principles](principles.md) and [development conventions](development.md)) and each directory's
`AGENTS.md` (from the `## Principles` section of its `README.md`). Commit the result alongside source edits.
`just check agents` detects drift.

- `just run-example <example>` — build this checkout and run `examples/<example>` with it (debug build), for example `01-room` or `nefor-agent`. Sets `NEFOR_DEV_DIR`, so the example agent installs nefor from this checkout.
- `just check default` — `just check static` and `just test default`; the ordinary scoped pre-commit check.
- `just check static` — check generated instructions, formatting, lints and the engine boundary of `just check default`; together with `just test default` it covers all of it.
- `just test default` — every quick Rust test, the same ones as bare `cargo test --workspace`, plus the checks that are not Cargo targets. The pre-push hook runs it.
- `just test rust NAME...` — some Rust tests, such as `just test rust liveness openai/program`; arguments for them follow `--`.
- `just check flows [F-NAME]` — the built agent, used like a person does, in a terminal and from a command line. See [Flows](../tests/flows/README.md).
- `just test full` — also the slow Rust tests (`test = false` in `Cargo.toml`) and some flows. See [Tests](testing.md), also for running several test commands at a time.
- `just lint rust` — workspace-wide Clippy with `-D warnings`, as CI runs it; `just check default` already includes it.
- `just lint lua` — selene over every tracked Lua file, and our own [ast-grep rules](../lint/rules) (also part of `just check default`); `just lint deps` — cargo-machete for unused Cargo dependencies (CI).
- `just diagnostics lua [paths]` — runs lua-language-server with `.luarc.json` and requires `jq`. Exits nonzero on findings in the selected files or directories (default: whole workspace), tool failure or an invalid report. Included in `just lint lua`, CI and `just check default` (CI uses LuaLS 3.18.2). Run `just diagnostics lua <path>` on Lua files you touch and fix what you introduce. `nefor.*` and test-harness globals are declared in `lua/meta/`; a new injected global needs a declaration there.
- `just diagnostics rust` — informational rust-analyzer results; not in CI or any gate. Results carry known false positives (inactive code, generated modules).
- `just fmt rust` — rustfmt; `just fmt all` also formats Markdown with Prettier.
- `just build release` — release build into `target/release/`.

Development builds omit debug information for workspace crates and dependencies.
For source-level backtraces, opt in with `CARGO_PROFILE_DEV_DEBUG=line-tables-only`;
for full debugger information, use `CARGO_PROFILE_DEV_DEBUG=2`.

## Worktree cleanup

`just prune-worktrees` goes through `.worktrees/` and leaves alone what a program has open or what changed within a day. Of the rest it removes the worktrees whose work is in main, and deletes `target/` and `tmp/` of the others, so keep nothing in `tmp/` that somebody needs later. `just prune-worktrees NAME` removes one that was given up. Branches stay, and so does a worktree with uncommitted files. `--dry-run` only says what would go.

## Versioning

Follow the [compatibility rule](principles.md).
Describe breaking changes and what to use instead in the changelog.

Keep the workspace version in `Cargo.toml` at the last published release, currently `0.4.0`, while developing. Identify unreleased work by its Git commit; do not assign the next release version to work in progress.

Change the version or create and publish a stable release tag only when the user explicitly requests a release. Ordinary commits and pushes do not create releases. For a requested release, select the version relative to the last published release: breaking changes require a new minor version; compatible changes use a patch version. Release tags use `v0.x.y`.

## Warm builds in new worktrees (macOS)

For a batch of worktrees on the same APFS volume, run `just build seed <directory>`
once with a new absolute path outside the worktrees. Before the first build in
each new checkout, run `just build warm <directory>` with that same path. It
requires an absent `target/` and the standard Cargo target location. Build and
run checks as usual. The seed contains external dependencies, not workspace
binaries; Cargo checks freshness in each private copy. Make a new seed after
toolchain or dependency changes. Never use a seed as a writable Cargo target.
