# Away from the terminal, with a time limit, and with nothing left running afterwards.
export isolated := "bun --no-env-file tests/run-isolated.ts"

_help:
    @"{{just_executable()}}" --list

# Run tests.
mod test 'just/test.just'

# Check the checkout before committing.
mod check 'just/check.just'

# Install the programs or the example agent.
mod install 'just/install.just'

# Find Rust, Lua or dependency issues.
mod lint 'just/lint.just'

# Editor diagnostics for Lua and Rust; informational, not part of any gate.
mod diagnostics 'just/diagnostics.just'

# Format source files.
mod fmt 'just/fmt.just'

# Build programs and distribution archives.
mod build 'just/build.just'

# Build this checkout and run an example by its folder name: just run-example 01-room
[positional-arguments]
[no-exit-message]
run-example *args:
    @bun --no-env-file examples/run-example.ts "$@"

# Free the space of worktrees nobody uses and remove the landed ones; preview with --dry-run.
[positional-arguments]
prune-worktrees *args:
    @bun --no-env-file "{{justfile_directory()}}/dev/prune-worktrees.ts" "$@"

# See in the browser what the saved sessions are made of. Port 0 takes a free one.
inspect-sessions host="127.0.0.1" port="0":
    NEFOR_SESSION_INSPECTOR_HOST={{host}} NEFOR_SESSION_INSPECTOR_PORT={{port}} bun dev/session-inspector/server.ts

# Use this repository’s formatting and pre-push checks in local Git.
enable-hooks:
    git config --local core.hooksPath .githooks

# Regenerate AGENTS.md after editing the Zen or working instructions.
agents:
    @"{{just_executable()}}" _agent-instructions > AGENTS.md

_agent-instructions:
    @echo '<!-- Generated from docs/zen.md and docs/agent-instructions.md by just agents. -->'
    @echo
    @cat docs/zen.md
    @echo
    @cat docs/agent-instructions.md
