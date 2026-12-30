set working-directory := ".."

_help:
    @"{{just_executable()}}" --list fmt

# Rust formatting check only.
check:
    $isolated cargo fmt --all --check

# Format Rust without touching unrelated Markdown files.
rust:
    cargo fmt --all

# Format every Rust file with rustfmt, every markdown file with prettier.
all: rust
    bunx prettier@latest --write '**/*.md'
    "{{just_executable()}}" agents
