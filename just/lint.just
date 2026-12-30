set working-directory := ".."

ast_grep := "uvx --from ast-grep-cli==0.51.4 ast-grep"

_help:
    @"{{just_executable()}}" --list lint

# Clippy with warnings as errors. The second run is for the slow tests, which --all-targets leaves out.
rust:
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo clippy --workspace --test '*' --locked -- -D warnings
    cargo clippy --workspace --lib --bins --locked -- -D warnings -D clippy::unwrap_used -D clippy::expect_used

# ast-grep calls every `ast-grep-ignore` in Lua unused, also those it needs, so that report is off.
# Lint Lua files with selene and with our own rules in lint/rules.
lua:
    "{{just_executable()}}" diagnostics::lua
    git ls-files -z '*.lua' | xargs -0 -r selene --quiet --no-summary
    {{ast_grep}} test --skip-snapshot-tests
    {{ast_grep}} scan --off=unused-suppression

# Report Cargo dependencies no crate uses (needs cargo-machete; offline).
deps:
    cargo machete
