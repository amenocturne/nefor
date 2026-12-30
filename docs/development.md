## Developing Nefor

### Rust

Use newtypes for values that must not mix and enums for states. Prefer immutable
values and keep I/O at the edges. Use `thiserror` for all errors—no `anyhow` and
no `Result<T, String>`. No `unwrap()`, `expect()`, or `unsafe` outside tests;
if an external library forces `unsafe`, contain it in a safe wrapper and cite
the rule in a `// SAFETY:` comment. Fix warnings and delete unused code instead
of adding `#[allow(...)]` suppressions (give shared test helpers proper crate
dependencies). Test public APIs in `tests/` and private items in a separate test
module beside the code.

### Lua

Keep top-level bindings constant after initialization; keep mutable state inside
the smallest function or component instance that needs it. Type closed sets with
LuaLS `---@enum` / `---@alias` and validate external inputs at boundaries. Run
`just diagnostics lua <path>` on changed Lua files and fix issues you introduce
rather than suppressing lints. Declare new injected globals in `lua/meta/`.

### Documentation

Keep docs short and focused on what code and code comments cannot say. Document
public behavior close to the interface and keep examples runnable. Leave task
IDs and history out of code. Fix stale comments as you go. Use `TODO:` only for
intentionally deferred work—naming what is needed and when—never to leave the
current task incomplete.

### Verification and Git

Run targeted checks while working. Before an ordinary code commit run
`just check default` once. For docs-only changes, run `just agents` when editing
generated instruction sources and verify with `just check agents`. Reserve
`just test full` for workspace-wide changes, release validation or an explicit
request. See `docs/commands.md` for details and `docs/testing.md` for test
placement.

Check `git log --oneline -10` before committing. Use short one-line subjects
without conventional prefixes, emoji or co-author trailers. Rebase before
integration; fast-forward only. Change versions or publish tags only on an
explicit release request.
