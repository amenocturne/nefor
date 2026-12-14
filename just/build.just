set working-directory := ".."

_help:
    @"{{just_executable()}}" --list build

# Build only the deterministic headless example agent's runtime processes.
headless:
    cargo build -p nefor -p nefor-wrapper -p nefor-lua-executor -p nefor-tui -p mag-plugin -p mock-plugin -p tool-gate-plugin -p basic-tools-plugin -p git-worktree-plugin -p chatgpt-provider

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
