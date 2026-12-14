set working-directory := ".."

_help:
    @"{{just_executable()}}" --list install

# Build a pinned checkout into explicit destinations.
[positional-arguments]
source expected_commit command engine_dir plugin_root build_target="target":
    bun --no-env-file tools/install-source.ts "$@"

# Install a matching engine and example agent; safe preserves an existing config.
[positional-arguments]
all channel="source" mode="safe":
    bun --no-env-file tools/install.ts "$@"

# Install runtime from source, latest or nightly.
[positional-arguments]
nefor channel="source" source_config="":
    bun --no-env-file tools/install-nefor.ts "$@"

# Copy a stamped example agent from the installed distribution, never the checkout.
[positional-arguments]
example mode="safe" engine="" example="":
    bun --no-env-file tools/install-example.ts "$@"
