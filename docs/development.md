## Developing Nefor

### Rust

Use newtypes for values that must not mix and enums for states. Prefer immutable
values and keep I/O at the edges. Use `thiserror` for domain errors, `anyhow`
only at the top level. No `unwrap()` or `expect()` outside tests. Delete unused
code rather than suppressing warnings. Test public APIs in `tests/` and private
items in a separate test module beside the code.

### Lua style

Initialize top-level bindings once. Keep mutable state inside the smallest
function that needs it. Run `just diagnostics lua <path>` on changed Lua files
and fix issues you introduce. Declare new injected globals in `lua/meta/`.

### Documentation

Document public behavior close to the interface. Keep examples runnable.
Leave task IDs and history out of code. Fix stale comments as you go.
Use `TODO:` for concrete unfinished work and say when it's needed.

### Verification and Git

Run targeted checks while working. Before an ordinary code commit run
`just check default` once. For docs only, check the affected docs. Reserve
`just test full` for workspace-wide changes, release validation or an explicit
request. See `docs/commands.md` for details.

Check `git log --oneline -10` before committing. Use short one-line subjects
without conventional prefixes, emoji or co-author trailers. Rebase before
integration; fast-forward only. Change versions or publish tags only on an
explicit release request.
