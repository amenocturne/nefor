test_isolation := env("NEFOR_TEST_ISOLATION", "guard")
export NEFOR_TEST_ISOLATION := test_isolation
export test_guard := "uv run --offline --no-project --no-python-downloads python -I -S tools/run-test-detached.py " + test_isolation + " --"

_help:
    @"{{just_executable()}}" --list

# Run deterministic lanes or focused tests.
mod test 'just/test.just'

# Check the checkout before committing.
mod check 'just/check.just'

# Install the runtime or example config.
mod install 'just/install.just'

# Find Rust, Lua or dependency issues.
mod lint 'just/lint.just'

# Editor diagnostics for Lua and Rust; informational, not part of any gate.
mod diagnostics 'just/diagnostics.just'

# Format source files.
mod fmt 'just/fmt.just'

# Build binaries and distribution archives.
mod build 'just/build.just'

# Prepare dependencies and test helpers.
mod prepare 'just/prepare.just'

# Build this checkout and run an example by its folder name: just run-example room
[positional-arguments]
[no-exit-message]
run-example *args:
    @bun --no-env-file tools/run-example.ts "$@"

# Remove clean landed worktrees; preview with --dry-run.
[positional-arguments]
prune-worktrees *args:
    @BUN_RUNTIME_TRANSPILER_CACHE_PATH=0 bun --no-env-file "{{justfile_directory()}}/tools/prune-worktrees.ts" "$@"

# Browse aggregate byte anatomy for sessions in the resolved Nefor data directory.
inspect-sessions host="127.0.0.1" port="3939":
    NEFOR_SESSION_INSPECTOR_HOST={{host}} NEFOR_SESSION_INSPECTOR_PORT={{port}} bun tools/session-inspector/server.ts

# Print the workspace package version from Cargo.toml.
version:
    @cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name=="nefor") | .version'
