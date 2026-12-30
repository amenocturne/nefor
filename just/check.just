set working-directory := ".."

_help:
    @"{{just_executable()}}" --list check

# What to run before a commit.
default: static
    "{{just_executable()}}" test::default

# The part of `default` that runs no tests: formatting, lints and the engine boundary.
static: agents engine-boundary
    "{{just_executable()}}" fmt::check lint::rust lint::lua

# Keep Lua and config loading out of the engine.
engine-boundary:
    #!/usr/bin/env bash
    set -euo pipefail
    packages=$(cargo tree --locked -p nefor --all-features --target all -e normal,build,dev --prefix none)
    if grep '^mlua' <<< "$packages"; then echo 'The engine must not depend on mlua.' >&2; exit 1; fi
    if grep -rnF init.lua engine/src; then echo 'The engine must not load a config.' >&2; exit 1; fi

# See and use the built agent like a person does (tests/flows/README.md): just check flows F-sessions
[positional-arguments]
flows *names:
    bun --no-env-file tests/rust-tests.ts build
    $isolated bun --no-env-file tests/flows/run.ts "$@"

# Check all generated AGENTS.md files without rewriting them.
agents:
    #!/usr/bin/env bash
    set -euo pipefail
    failed=0
    check() {
        local target="$1"; shift
        if ! "$@" | diff -u "$target" -; then
            failed=1
        fi
    }
    check AGENTS.md "{{just_executable()}}" _root-agent-instructions
    while IFS= read -r dir; do
        check "$dir/AGENTS.md" "{{just_executable()}}" _dir-agent-instructions "$dir"
    done < <("{{just_executable()}}" _agent-dirs)
    if [ "$failed" -ne 0 ]; then
        echo 'Check the instruction sources and run just agents.' >&2
        exit 1
    fi
