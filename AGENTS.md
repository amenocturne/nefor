# Nefor

The engine carries messages and runs processes. The Lua executor loads the user's
`init.lua`. The config chooses the plugins and connects them. The agent in
`examples/nefor-agent/` is one such config.

## Before changing code

Read the [manifesto](docs/manifesto.md) and [development guide](docs/development.md).
Check every feature against the manifesto. Redesign or reject a conflicting feature.
Reconsider the manifesto explicitly only if the conflict exposes a fundamental mistake.

Use [architecture](docs/architecture.md) to locate behavior,
[principles](docs/principles.md) for design and documentation decisions, and
[tests](docs/testing.md) when adding tests or running checks in parallel.
The [README](README.md) lists the rest.

## Verification

Run targeted checks while working, including `just diagnostics lua <path>` for
Lua changes. Fix diagnostics you introduce. For an ordinary code commit run
`just check default` once. Documentation-only changes need the relevant documentation
checks. Reserve `just test full` for changes across the workspace, release validation
or an explicit request. See the [command guide](docs/development.md#commands)
for the scope of each check.

Keep the workspace version at the last release. Use the Git commit to identify
development builds. Only change the version or publish a stable release tag when
explicitly asked to release. See [versioning](docs/development.md#versioning).

## Git

- **Rebase, not merge.** Always rebase feature branches onto main before fast-forwarding. No merge commits in the history.
- Check `git log --oneline -10` before your first commit to match existing message style.
- Minimal one-line commit messages — no body unless the "why" isn't obvious from the diff.
- No Co-Authored-By lines, no emoji prefixes, no conventional-commit prefixes.
