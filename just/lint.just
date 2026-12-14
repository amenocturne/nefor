set working-directory := ".."

_help:
    @"{{just_executable()}}" --list lint

# Clippy across the workspace with warnings promoted to errors — matches CI.
rust:
    cargo clippy --workspace --all-targets --locked -- -D warnings

# Lint tracked Lua files with selene.
lua:
    git ls-files -z '*.lua' | xargs -0 -r selene --quiet --no-summary

# Report Cargo dependencies no crate uses (needs cargo-machete; offline).
deps:
    cargo machete
