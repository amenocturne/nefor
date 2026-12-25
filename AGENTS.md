# nefor

## What this is

A small engine that carries messages and runs processes, plus Lua code that a config composes into whatever it builds. The engine runs one initial process, the Lua executor (`executor/`), which loads `init.lua`; the config starts plugins (separate programs) and drives them through their owning actors. The example agent in `examples/nefor-agent/` is one such config. See [`docs/architecture.md`](docs/architecture.md).

## Manifesto

[`docs/manifesto.md`](docs/manifesto.md) governs Nefor development. Check every feature design against it before changing code. If a feature conflicts with the manifesto, redesign or reject the feature; only rarely, when the conflict exposes a fundamental mistake, reconsider the manifesto explicitly before making code changes.

## Conventions (enforced)

- Errors: `thiserror` for domain errors, `anyhow` only at the top boundary (`main.rs`).
- No `unwrap()` / `expect()` outside tests.
- Tests live beside the code, not in it. What a crate makes public is tested under its `tests/`; tests that need private items have a file of their own (`#[cfg(test)] mod tests;`).
- Newtype what must not be mixed up, such as `ProcessName` and `DataDir`.
- Enums (ADTs) for state; no boolean flags alongside sentinel variants.
- Immutability by default; I/O only at boundaries.
- No YAML/TOML/JSON config schema in core — config is `init.lua`.
- Plugins are separate OS processes; the Lua side connects them to the bus. The TUI renderer is a library linked into `nefor`, not a plugin process.
- Comments only for non-obvious _why_; code is self-documenting for _what_.
- No `#[allow(dead_code)]` once a feature is implemented: delete the dead code instead. Unfinished work in progress may carry it temporarily, but it must be gone before the change lands.

## Comments

A comment says why, or what the code itself cannot say. Do not restate what the
code already does.

- **Invariants and contracts go into code first.** Prose stating an invariant or
  contract is a signal to check whether the code can enforce it, not a keeper.
  First try to express it as a unit test, a state machine, or a type-level
  restriction; prose drifts and breaks as code changes.
- **Library documentation stays.** Comments that read as real library
  documentation (in the style of `tokio`'s docs) stay and may grow; that is the
  place for nuances.
- **No task, phase, decision, or spec-section IDs in code.** Work organization
  is internal; never reference those IDs in code or comments (for example,
  `Task 4` or `§3.2`).
- **No change history.** Git has it; do not describe what the code used to do or
  what a commit changed.
- **Past incidents behind surprising behavior.** Decide case by case whether the
  incident belongs in a comment or only in git.
- **No numbers the code can change.** Do not put counts or limits in comments
  that drift when the code changes (for example, `"the four handlers"`).
- **Test comments.** Comment a test only when its intent is not clear from its
  name; do not narrate test steps (for example, `// arrange`).
- **Banners and dividers.** Use them (for example, `// === Helpers ===`) only
  where code teaches how it works, such as `examples/`. Elsewhere, do not add
  them; a file that needs banners to navigate probably needs splitting.
- **The example config has its own standards.** `examples/nefor-agent/` reads
  like a guide to how Nefor works, with as many comments as that takes.
- **What is left for later** is `TODO: ...`, saying what has to be done and when.
  The push hook lists them all.
- **Wrong comments.** Delete or fix any wrong comment in the change that touches
  the code.

## Lua style

- **What a file defines at its top level doesn't change.** Give a variable its
  value where it is declared, and don't assign to it or fill it from elsewhere
  in the file. A bare `local door` that some function sets later makes a reader
  look for everyone who can touch it. Pass the value to the functions that need
  it, or declare it before them.
- **What has to change is local to the smallest function that needs it.**
  Filling a table in the loop right below it and only reading it afterwards is
  fine. State that lasts, such as an actor's, belongs inside the function that
  makes the actor.
- `just lint lua` finds the variables that break this, except in tests. The few
  that are right as they are, such as a cache the whole process shares, say why
  in a comment, with `-- ast-grep-ignore: changing-file-variable` on the line
  above the variable.

## Commands

- Verification breadth is part of this repository's workflow, not a generic completion ritual. During development, run only tests targeted at the code and behavior that changed.
- For an ordinary scoped code commit, run the relevant targeted tests and then `just check default` once. This is the repository-defined completion lane; do not add broader suites merely because the work is being committed. Documentation-only changes need only their relevant documentation checks.
- Run subsystem recipes such as `just test example`, `just test tui-chat`, only when the affected behavior requires them. Reserve `just test full` for changes with an actual cross-workspace blast radius, release validation, or an explicit assignment naming that breadth. Reaching the end of a work unit, verification phase, or commit is not itself a trigger for any broader check. Do not run multiple broad recipes as cumulative reassurance.
- `just run-example <example>` — build this checkout and run `examples/<example>` with it (debug build), for example `room` or `nefor-agent`. Sets `NEFOR_DEV_DIR`, so the example agent installs nefor from this checkout.
- `just check default` — formatting, clippy with warnings as errors (as in CI), selene Lua lint and `just test default`; the ordinary scoped pre-commit check.
- `just check static` — only the formatting, lints and engine boundary of `just check default`; together with `just test default` it covers all of it.
- `just test default` — every quick Rust test, the same ones as bare `cargo test --workspace`, plus the checks that are not Cargo targets. The pre-push hook runs it.
- `just test rust NAME...` — some Rust tests, such as `just test rust liveness openai/program`; arguments for them follow `--`.
- `just check flows [F-NAME]` — the built agent, used like a person does, in a terminal and from a command line. See `tests/flows/README.md`.
- `just test full` — also the slow Rust tests (`test = false` in `Cargo.toml`) and some flows. See `docs/testing.md`, also for running several test commands at a time.
- `just lint rust` — workspace-wide Clippy with `-D warnings`, as CI runs it; `just check default` already includes it.
- `just lint lua` — selene over every tracked Lua file, and our own ast-grep rules from `lint/rules/` (also part of `just check default`); `just lint deps` — cargo-machete for unused Cargo dependencies (CI).
- `just diagnostics lua [paths]` / `just diagnostics rust` — editor diagnostics (lua-language-server per `.luarc.json`, rust-analyzer); informational, not in CI or any gate. Run `just diagnostics lua <path>` on Lua files you touch and fix what you introduce. `nefor.*` and test-harness globals are declared in `lua/meta/`; a new injected global needs a declaration there. Rust results carry known false positives (inactive code, generated modules).
- `just fmt rust` — rustfmt; `just fmt all` also formats Markdown with Prettier.
- `just build release` — release build into `target/release/`.

Development builds omit debug information for workspace crates and dependencies.
For source-level backtraces, opt in with `CARGO_PROFILE_DEV_DEBUG=line-tables-only`;
for full debugger information, use `CARGO_PROFILE_DEV_DEBUG=2`.

### Worktree cleanup

`just prune-worktrees` goes through `.worktrees/` and leaves alone what a program has open or what changed within a day. Of the rest it removes the worktrees whose work is in main, and deletes `target/` and `tmp/` of the others, so keep nothing in `tmp/` that somebody needs later. `just prune-worktrees NAME` removes one that was given up. Branches stay, and so does a worktree with uncommitted files. `--dry-run` only says what would go.

## Docs

[`README.md`](README.md) lists the documents. [`docs/architecture.md`](docs/architecture.md) says what belongs where, [`docs/principles.md`](docs/principles.md) how to decide and how to write documentation, [`docs/testing.md`](docs/testing.md) how the tests run.

## Compatibility policy (pre-public)

Compatibility guarantees apply to published releases: `0.y.x` stays backwards compatible with `0.y.0`, while a new minor release may break compatibility. Prefer the clean shape over migration paths, compat shims, or old-session support: do not build fallbacks for prior wire formats, session layouts, or config shapes; delete replaced code instead of deprecating it. Old sessions failing to resume across a minor bump is acceptable. This holds until the project goes public and gains daily-driver users.

## Versioning

Keep the workspace version in `Cargo.toml` at the last published release, currently `0.4.0`, while developing. Identify unreleased work by its Git commit; do not assign the next release version to work in progress.

Change the version or create and publish a stable release tag only when the user explicitly requests a release. Ordinary commits and pushes do not create releases. For a requested release, select the version relative to the last published release: breaking changes require a new minor version; compatible changes use a patch version. Release tags use `v0.x.y`.

## Git

- **Rebase, not merge.** Always rebase feature branches onto main before fast-forwarding. No merge commits in the history.
- Check `git log --oneline -10` before your first commit to match existing message style.
- Minimal one-line commit messages — no body unless the "why" isn't obvious from the diff.
- No Co-Authored-By lines, no emoji prefixes, no conventional-commit prefixes.

## Warm builds in new worktrees (macOS)

For a batch of worktrees on the same APFS volume, run `just build seed <directory>`
once with a new absolute path outside the worktrees. Before the first build in
each new checkout, run `just build warm <directory>` with that same path. It
requires an absent `target/` and the standard Cargo target location. Build and
run checks as usual. The seed contains external dependencies, not workspace
binaries; Cargo checks freshness in each private copy. Make a new seed after
toolchain or dependency changes. Never use a seed as a writable Cargo target.
