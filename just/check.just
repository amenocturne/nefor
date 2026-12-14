set working-directory := ".."

_help:
    @"{{just_executable()}}" --list check

# Run pre-commit checks and fast tests.
default: engine-boundary
    "{{just_executable()}}" fmt::check lint::rust lint::lua test::docs test::fast check::test-lanes test::tty-isolation

# Keep Lua and config loading out of the engine.
engine-boundary:
    bun --no-env-file tools/check-engine-boundary.ts

# Prove that every Cargo and non-Cargo verification target has one lane.
test-lanes:
    $test_guard tools/check-test-lanes.sh

# Run the offline black-box flow pack (see tests/flows/README.md).
[positional-arguments]
flows *ids:
    $test_guard bun --no-env-file tests/flows/run.ts "$@"

# Validate locally installed prerequisites without downloading or installing anything.
source-install:
    tools/preflight-source-install.sh
