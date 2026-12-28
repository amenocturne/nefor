set working-directory := ".."

rust_tests := "bun --no-env-file tests/rust-tests.ts"

_help:
    @"{{just_executable()}}" --list test

# Everything quick. The pre-push hook runs it.
[parallel]
default: docs scripts (rust "default")

# Everything, with the slow Rust tests and the built agent on a screen. CI runs it.
full: docs scripts build-version
    #!/usr/bin/env bash
    set -euo pipefail
    NEFOR_TEST_REAL_DA=$(bun --no-env-file tests/da.ts)
    export NEFOR_TEST_REAL_DA
    {{rust_tests}} full
    "{{just_executable()}}" check::flows F-demo F-workflows/sidebar-scroll F-status-and-errors F-input-and-skills F-last-laugh

# Some Rust tests by name, and what to pass to them: just test rust liveness openai/program -- --nocapture
[positional-arguments]
rust *names:
    @{{rust_tests}} "$@"

# The example agent, up to a whole workflow, with a script as its model.
example:
    {{rust_tests}} example_sessions_test example_startup_test example_provider_test \
      example_agentic_cli_test example_lead_workflow_test example_lead_role_test example_mag_kernel_test \
      example_adapters_test instruction_files_test read_only_tools_test

# The model providers, with local sockets.
provider:
    {{rust_tests}} openai/program chatgpt/program example_provider_test

# The chat and how the terminal draws it.
tui-chat:
    {{rust_tests}} tui/unit screen terminal_termination \
      frontend_lua_test chat_workflow_controls_test plugin_libs_test

# The version a program says it has, after commits and tags, in a repository made for it.
build-version:
    tests/test-build-version.sh

# The links between the documents.
docs:
    bun --no-env-file docs/check-markdown-links.ts

# Test the local development, packaging and test scripts.
scripts:
    bun test --no-env-file --timeout 60000 ./dev ./distribution ./tests
