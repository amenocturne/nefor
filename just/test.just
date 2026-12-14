set working-directory := ".."

_help:
    @"{{just_executable()}}" --list test

# Exercise the test owner and recipe guards with synthetic processes only.
tty-isolation:
    $test_guard uv run --offline --no-project --no-python-downloads python -I -S tests/tui/test_session_isolation.py "{{just_executable()}}"

# Verify worktree cleanup against offline scratch repositories only.
prune-worktrees:
    bun test --no-env-file --timeout 60000 ./tools/prune-worktrees.test.ts

# Exercise the fail-closed checker against repository-owned negative fixtures.
lanes-checker:
    tools/test-test-lanes-checker.sh

# Verify source, artifact, and Brew example agent routing with local stubs.
install-routes:
    bash tools/test-install-routes.sh

# Check native dependency relocation offline.
lua-dylibs:
    tools/test-lua-dylibs.sh

# Run the bounded deterministic lane.
default timeout="7200": source-prerequisites _check-lanes tty-isolation lanes-checker lua-dylibs install-routes package-release docs session-inspector prune-worktrees
    @echo "=== TEST LANE: default deterministic ==="
    cargo run --quiet -p nefor-cargo-test-harness -- --lane default "{{timeout}}"

# Validate local Markdown links and anchors without network access.
docs:
    $test_guard bun tools/check-markdown-links.ts

# Run the fast confidence set.
fast:
    $test_guard bun --no-env-file tools/test-fast.ts

# Check HTTP with an explicit engine and Lua tree.
pm-http engine tree scratch:
    uv run --no-project python lua/nefor-pm/tests/transport.py --engine "{{engine}}" --tree "{{tree}}" --repo "{{justfile_directory()}}" --scratch "{{scratch}}"

# Nefor package-manager checkout, locking, local-source, and build behavior.
pm:
    cargo test -p nefor-lua-executor --features full-tests --test nefor_pm_test

# Exercise the example agent and bundled tools.
example:
    bun --no-env-file tools/test-example.ts

# Physical no-IP mock startup and live Git Actions check (Apple Silicon only).
stock-instruction-git binaries classifier lua_deps:
    uv run --offline --no-project tests/stock-instruction-git/witness.py '{{binaries}}' '{{classifier}}' '{{lua_deps}}'

# Exercise headless startup and sessions with mocks.
headless: _build-headless
    bun --no-env-file tools/test-headless.ts

# One engine integration target, including Lua contract harnesses.
[positional-arguments]
engine target *args:
    $test_guard cargo test -p nefor --features full-tests --test "$@"

# One Lua executor integration target: in-process Lua contract harnesses.
[positional-arguments]
executor target *args:
    $test_guard cargo test -p nefor-lua-executor --features full-tests --test "$@"

# Real gate/worktree admission checks require current runtime helpers.
producer-admission: _build-headless
    "{{just_executable()}}" test engine producer_admission_process_test

# Provider Lua lowering and private-wire contract, without sockets or provider calls.
[positional-arguments]
provider-lua *args:
    cargo test -p nefor-lua-executor --test openai_provider_lib_test "$@"

# Run provider translation and local socket tests.
provider:
    bun --no-env-file tools/test-provider.ts

# One OpenAI-provider integration target with optional test-runner filters.
[positional-arguments]
openai-provider target="openai_provider_default" *args:
    cargo test -p openai-provider --features full-tests --test "$@"

# Focused OpenAI-provider policy/parser and replay-safety unit tests.
[positional-arguments]
openai-provider-unit *args:
    cargo test -p openai-provider --lib "$@"

# Focused ChatGPT-provider dispatcher/parser unit tests.
[positional-arguments]
chatgpt-provider-unit *args:
    cargo test -p chatgpt-provider --lib "$@"

# One ChatGPT-provider integration target with optional filters.
[positional-arguments]
chatgpt-provider target *args:
    cargo test -p chatgpt-provider --features full-tests --test "$@"

# Exercise routed web requests against a local endpoint.
routed-web-e2e:
    cargo build -p nefor -p tool-gate-plugin -p chatgpt-provider
    cargo test -p nefor --features full-tests --test routed_web_e2e -- --test-threads=1

# Native TUI receiver, rendering, layout, input, and scrolling.
tui:
    $test_guard cargo test -p nefor-tui

# Drive the real agent example through the environment-managed tui-driver.
tui-scenarios prepared="false":
    $test_guard bash tools/run-tui-scenarios.sh "{{ justfile_directory() }}" "{{prepared}}"

# Native terminal, stock chat model, and real agent example scenarios.
tui-all: tui-chat tui-scenarios

# Check stock chat and terminal updates.
tui-chat: tui
    $test_guard cargo test -p nefor-lua-executor --test frontend_lua_test --test chat_workflow_controls_test --test plugin_libs_test

# Run all deterministic targets and operational checks.
[positional-arguments]
full timeout="7200": source-prerequisites _check-lanes tty-isolation lanes-checker lua-dylibs install-routes package-release prune-worktrees
    bun --no-env-file tools/test-full.ts "$@"

# Validate that a built workspace becomes a complete installable distribution.
[positional-arguments]
release-bundle prepared="false" binaries="":
    bun --no-env-file tools/test-release-bundle.ts "$@"

# Deterministic process-level checks kept separate from the fast default suite.
integration: release-bundle tui-scenarios

# Focused version-stamp invalidation coverage for normal and linked Git worktrees.
build-version:
    tools/test-build-version.sh

# Focused shipped-kernel tests, including graph lowering and deterministic capability execution.
[positional-arguments]
mag-kernel *args:
    cargo test -p mag-plugin --features full-tests --test mag_plugin_full "$@"

# Focused backend and persistence-boundary tests for the session inspector.
session-inspector:
    bun test ./tools/session-inspector/server.test.ts

# Focused MAG plugin target through prepared, signed binaries and the watchdog.
[positional-arguments]
mag target="mag_plugin_default" *args:
    bun --no-env-file tools/test-plugin.ts mag-plugin "$@"

# Focused basic-tools target through prepared, signed binaries and the watchdog.
[positional-arguments]
basic-tools target="basic_tools_default" *args:
    bun --no-env-file tools/test-plugin.ts basic-tools "$@"

# Separate-process canonical compaction acceptance, with deterministic native mock only.
compaction: _build-headless
    "{{just_executable()}}" test engine compaction_process

# Check a source config against MAG factories.
source-config config:
    NEFOR_SOURCE_CONFIG="{{config}}" "{{just_executable()}}" test mag compaction_bridge source_config

# Bounded prerequisite/discovery/download failure coverage (no public network).
source-prerequisites:
    bun test --timeout 20000 ./tools/source-prerequisites.test.ts

# Opt-in actual source install with empty user settings/cache and private destinations.
source-install revision scratch:
    tools/accept-source-install.sh "{{revision}}" "{{scratch}}"

# Check native HTTPS in a relocated runtime.
[positional-arguments]
runtime-transport engine runtime scratch *args:
    uv run --no-project python -B tools/runtime-native-transport.py "$@"

# Offline package command, inventory and native closure checks.
[positional-arguments]
package-release *args:
    tools/test-package-release.sh "$@"

_check-lanes:
    "{{just_executable()}}" check test-lanes

_build-headless:
    "{{just_executable()}}" build headless
