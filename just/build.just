set working-directory := ".."

_help:
    @"{{just_executable()}}" --list build

# Every program and test. After it, NEFOR_TESTS_BUILT=1 runs tests without building (see docs/testing.md).
tests:
    bun --no-env-file tests/rust-tests.ts build

# Release build of the whole workspace into target/release/.
release:
    cargo build --workspace --release

# Build and archive a native runtime from a committed revision into an absent directory.
[positional-arguments]
package target output revision="HEAD":
    bun --no-env-file distribution/package-release.ts "$@"

# Build a dependency-only Cargo target for new worktrees (macOS).
[positional-arguments]
seed directory:
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -- "$1"
    export CARGO_TARGET_DIR="$(cd "$1" && pwd)/dependencies"
    cargo build --workspace --locked
    # Local executables and build scripts embed checkout paths and Git state.
    args=()
    while read -r name; do args+=(-p "$name"); done < <(cargo metadata --locked --no-deps --format-version 1 | jq -r '.packages[].name')
    cargo clean --locked "${args[@]}"
    mv "$CARGO_TARGET_DIR" "$1/ready"

# Start with private copies of a seed's dependencies, never another worktree's binaries.
[positional-arguments]
warm directory:
    #!/usr/bin/env bash
    set -eu
    test -d "$1/ready/debug/deps" || { echo 'Expected a completed build seed' >&2; exit 1; }
    mkdir target
    /bin/cp -cRp "$1/ready/." target/
