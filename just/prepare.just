set working-directory := ".."

_help:
    @"{{just_executable()}}" --list prepare

# Fetch all workspace dependencies without compiling — warms the cache.
cargo:
    cargo fetch

# Build the runtime helpers used by the MAG process E2E tests.
mag-e2e:
    cargo build --locked --bins -p mag-plugin -p tool-gate-plugin -p basic-tools-plugin -p openai-provider -p chatgpt-provider
