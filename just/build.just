set working-directory := ".."

_help:
    @"{{just_executable()}}" --list build

# Build only the deterministic headless example agent's runtime processes.
headless:
    cargo build -p nefor -p nefor-wrapper -p nefor-lua-executor -p mag-plugin -p mock-plugin -p tool-gate-plugin -p basic-tools-plugin -p git-worktree-plugin -p chatgpt-provider

# Release build of the whole workspace into target/release/.
release:
    cargo build --workspace --release

# Measure cold and warm builds of a Git ref.
bench ref="HEAD" component="workspace" profile="dev" output="tmp/build-bench/results.jsonl":
    tools/bench-build.sh "{{ref}}" "{{component}}" "{{profile}}" "{{output}}"

# Remove the entire target/ directory. Next build is a full cold compile.
clean:
    cargo clean

# Build and archive a native runtime from a committed revision into an absent directory.
package target output revision="HEAD":
    uv run --no-project python -B tools/package-release.py "{{target}}" "{{output}}" "{{revision}}"

# Build a dependency-only Cargo target for new worktrees (macOS).
[positional-arguments]
seed directory:
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -- "$1"
    export CARGO_TARGET_DIR="$(cd "$1" && pwd)/dependencies"
    cargo build --workspace --locked
    # Local executables and build scripts embed checkout paths and Git state.
    packages=$(cargo metadata --locked --format-version 1 --no-deps | bun --no-env-file -e 'for (const p of (await Bun.stdin.json()).packages) console.log(p.name)')
    args=()
    while read -r name; do args+=(-p "$name"); done <<< "$packages"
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
