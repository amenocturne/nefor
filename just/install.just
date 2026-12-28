set working-directory := ".."

_help:
    @"{{just_executable()}}" --list install

# The programs and the example agent; channel is source, latest or nightly, mode is safe or force.
[positional-arguments]
all channel="source" mode="safe":
    @bun --no-env-file distribution/install.ts all "$@"

# Only the programs. An existing config stays as it is.
[positional-arguments]
nefor channel="source":
    @bun --no-env-file distribution/install.ts nefor "$@"

# Only the example agent, as the config; the installed one, or the one in the folder given.
[positional-arguments]
example mode="safe" agent="":
    @bun --no-env-file distribution/install.ts example "$@"
