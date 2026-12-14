set working-directory := ".."

_help:
    @"{{just_executable()}}" --list prepare

# Fetch all workspace dependencies without compiling — warms the cache.
cargo:
    cargo fetch

# Build, sign, and verify the runtime helpers used by the MAG process E2E tests.
mag-e2e:
    cargo run --quiet -p nefor-cargo-test-harness -- --prepare-mag-e2e

# Prepare the example agent's declared Lua dependencies into a private platform-specific tree.
lua-dependencies tree="target/lua-dependencies":
    tools/prepare-lua-dependencies.sh lua/nefor-pm/nefor-pm-dev-1.rockspec lua/nefor-pm/dependencies.lock "{{tree}}"
