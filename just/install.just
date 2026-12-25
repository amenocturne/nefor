set working-directory := ".."

_help:
    @"{{just_executable()}}" --list install

# The programs and the example agent; channel is source, latest or nightly, mode is safe or force.
[positional-arguments]
all channel="source" mode="safe":
    @bun --no-env-file tools/install.ts all "$@"

# Only the programs. An existing config stays as it is.
[positional-arguments]
nefor channel="source":
    @bun --no-env-file tools/install.ts nefor "$@"

# Only the example agent, as the config; from the installed programs, or from the ones given.
[positional-arguments]
example mode="safe" nefor="" agent="":
    @bun --no-env-file tools/install.ts example "$@"
