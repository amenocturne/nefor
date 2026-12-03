default:
    @just --list

# Launch the nefor TUI against this exact checkout (debug build).
run:
    #!/usr/bin/env bash
    set -euo pipefail
    export RUST_LOG=debug
    export NEFOR_DEV_DIR="{{justfile_directory()}}"
    export NEFOR_CONFIG_DIR="{{justfile_directory()}}/examples/nefor-agent"
    cargo build --workspace --locked
    cargo run --bin nefor

# Launch this checkout's example with separate data and sessions.
[positional-arguments]
run-example *args:
    #!/usr/bin/env bash
    set -euo pipefail
    export NEFOR_DEV_DIR="{{justfile_directory()}}"
    export NEFOR_CONFIG_DIR="$NEFOR_DEV_DIR/examples/nefor-agent"
    export NEFOR_DATA_DIR="${HOME:?HOME must be set}/.local/share/nefor-example"
    export NEFOR_SESSIONS_DIR="$NEFOR_DATA_DIR/sessions"
    export CARGO_TARGET_DIR="$NEFOR_DEV_DIR/target"
    unset NEFOR_RUNTIME_ROOT NEFOR_EXECUTABLE_ROOT NEFOR_LOG_FILE NEFOR_LOG_STDERR
    # Optional shared ChatGPT login: manually symlink $NEFOR_DATA_DIR/chatgpt-auth.json
    # to the existing distribution's auth file once. The launcher never creates the link.
    cd "$NEFOR_DEV_DIR"
    cargo build --workspace --locked --target-dir "$NEFOR_DEV_DIR/target"
    exec "$NEFOR_DEV_DIR/target/debug/nefor" "$@"

# Fetch all workspace dependencies without compiling — warms the cache.
setup:
    cargo fetch

# Complete bounded default lane for ordinary local verification.
test: test-default

# Formatting plus fast tests; use before committing ordinary scoped changes.
check: fmt-check test-docs test-fast check-test-lanes

# Prove that every Cargo and non-Cargo verification target has one lane.
check-test-lanes:
    tools/check-test-lanes.sh

# Remove landed, unused linked worktrees under the primary .worktrees/ (--dry-run previews). Only untracked files under plugins/mag/output-drafts/ and Git-ignored files under root target/ or tmp/ are disposable, even if handwritten; tracked files under root tmp/ and other local changes keep the worktree.
# Landed means reachable from local main or all otherwise-missing commits have equivalent patches.
[positional-arguments]
prune-worktrees *args:
    @BUN_RUNTIME_TRANSPILER_CACHE_PATH=0 bun --no-env-file "{{justfile_directory()}}/tools/prune-worktrees.ts" "$@"

# Verify worktree cleanup against offline scratch repositories only.
test-prune-worktrees:
    bun test --no-env-file --timeout 60000 tools/prune-worktrees.test.ts

# Exercise the fail-closed checker against repository-owned negative fixtures.
test-test-lanes-checker:
    tools/test-test-lanes-checker.sh

# Verify source, artifact, and Brew example agent routing with local stubs.
test-install-routes:
    bash tools/test-install-routes.sh

# Verify distribution-owned native dependency relocation without platform tool side effects.
test-lua-dylibs:
    tools/test-lua-dylibs.sh

# Build once and execute every default deterministic target from prepared artifacts; bare Cargo exposes the same lane.
test-default timeout="7200": test-source-prerequisites check-test-lanes test-test-lanes-checker test-lua-dylibs test-install-routes test-package-release test-docs test-session-inspector test-prune-worktrees
    @echo "=== TEST LANE: default deterministic ==="
    cargo run --quiet -p nefor-cargo-test-harness -- --lane default "{{timeout}}"

# Validate local Markdown links and anchors without network access.
test-docs:
    bun tools/check-markdown-links.ts

# Rust formatting check only.
fmt-check:
    cargo fmt --all --check

# Core confidence set for engine, example Lua, and tool plumbing changes.
test-fast:
    cargo test -p nefor --lib
    cargo test -p nefor --test conversation_manager_test
    cargo test -p nefor --test message_type_test
    cargo test -p nefor --test example_tool_gate_test
    cargo test -p nefor --test read_only_tools_test
    cargo test -p nefor --test tool_constructor_test
    # The file-approval fixture launches these sibling binaries beside nefor.
    cargo build --bins -p mag-plugin -p mock-plugin -p basic-tools-plugin -p tool-gate-plugin
    cargo test -p nefor --test capability_tools_test
    cargo test -p tool-gate-plugin
    cargo test -p nefor-tui --test chat_smoke_test chat_lua_loads_and_renders_initial_frame -- --exact

# Exercise the installed external HTTP stack inside an explicit engine and Lua tree.
test-pm-http engine tree scratch:
    uv run --no-project python lua/nefor-pm/tests/transport.py --engine "{{engine}}" --tree "{{tree}}" --repo "{{justfile_directory()}}" --scratch "{{scratch}}"

# Nefor package-manager checkout, locking, local-source, and build behavior.
test-pm:
    cargo test -p nefor --features full-tests --test nefor_pm_test

# Example agent Lua, session, workflow, role, and bundled tool integration tests.
test-example:
    cargo test -p nefor --test example_tool_gate_test
    cargo test -p nefor --features full-tests --test example_sessions_test
    cargo test -p nefor --test example_startup_test
    cargo test -p nefor --test example_openai_provider_test
    cargo test -p nefor --test example_agentic_workflow_test
    cargo test -p nefor --test example_agentic_cli_test
    cargo test -p nefor --features full-tests --test example_lead_workflow_test
    cargo test -p nefor --test example_lead_role_test
    cargo test -p nefor --test example_mag_kernel_test
    cargo test -p nefor --test example_ncp_test
    cargo test -p nefor --test instruction_files_test
    cargo test -p nefor --test read_only_tools_test

# Build only the deterministic headless example agent's runtime processes.
build-headless:
    cargo build -p nefor -p mag-plugin -p mock-plugin -p tool-gate-plugin -p basic-tools-plugin -p git-worktree-plugin

# Headless startup, persistence, and non-TTY process acceptance (mock provider only).
test-headless: build-headless
    just test-engine example_startup_test
    just test-engine example_agentic_cli_test
    just test-engine example_sessions_test
    just test-engine example_agentic_workflow_test
    just test-engine example_lead_workflow_test
    just test-engine agentic_cli_mock_e2e

# Format Rust without touching unrelated Markdown files.
fmt-rust:
    cargo fmt --all

# One engine integration target, including Lua contract harnesses.
test-engine target *args:
    cargo test -p nefor --features full-tests --test {{target}} {{args}}

# Real gate/worktree admission checks require current runtime helpers.
test-producer-admission: build-headless
    just test-engine producer_admission_process_test

# Provider Lua lowering and private-wire contract, without sockets or provider calls.
test-provider-lua *args:
    cargo test -p nefor --test openai_provider_lib_test {{args}}

# Provider/API translation tests; may need local socket binding permissions.
test-provider:
    cargo test -p openai-provider --lib
    cargo test -p openai-provider --test openai_provider_default
    cargo test -p openai-provider --features full-tests --test stream_integration
    cargo test -p openai-provider --features full-tests --test completion_dispatch
    cargo test -p chatgpt-provider --features full-tests
    cargo test -p generic-provider
    cargo test -p nefor --test openai_provider_lib_test
    cargo test -p nefor --test example_openai_provider_test

# One OpenAI-provider integration target with optional test-runner filters.
test-openai-provider target="openai_provider_default" *args:
    cargo test -p openai-provider --features full-tests --test {{target}} {{args}}

# Focused OpenAI-provider policy/parser and replay-safety unit tests.
test-openai-provider-unit *args:
    cargo test -p openai-provider --lib {{args}}

# Focused ChatGPT-provider dispatcher/parser unit tests.
test-chatgpt-provider-unit *args:
    cargo test -p chatgpt-provider --lib {{args}}

# One ChatGPT-provider integration target with optional filters.
test-chatgpt-provider target *args:
    cargo test -p chatgpt-provider --features full-tests --test {{target}} {{args}}

# Real engine + tool-gate + ChatGPT provider against a deterministic local web endpoint.
test-routed-web-e2e:
    cargo build -p nefor -p tool-gate-plugin -p chatgpt-provider
    cargo test -p nefor --features full-tests --test routed_web_e2e -- --test-threads=1

# Build, sign, and verify the runtime helpers used by the MAG process E2E tests.
prepare-mag-e2e:
    cargo run --quiet -p nefor-cargo-test-harness -- --prepare-mag-e2e

# TUI rendering, layout, input, scrolling, and widget unit tests.
test-tui:
    cargo test -p nefor-tui --lib

# Drive the real agent example through the environment-managed tui-driver.
test-tui-scenarios prepared="false":
    #!/usr/bin/env bash
    set -euo pipefail
    repo="{{ justfile_directory() }}"
    target="${CARGO_TARGET_DIR:-$repo/target}"
    if [[ "$target" != /* ]]; then target="$repo/$target"; fi
    if ! command -v tui-driver >/dev/null 2>&1; then
      echo "tui-driver is not installed; use this environment's managed installation" >&2
      exit 127
    fi
    mkdir -p "{{ justfile_directory() }}/tmp"
    suite_dir="$(mktemp -d "{{ justfile_directory() }}/tmp/tui-driver-suite.XXXXXX")"
    trap 'rm -rf "$suite_dir"' EXIT
    rm -rf "{{ justfile_directory() }}/tmp/tui-driver-artifacts"
    if [ "{{prepared}}" != "true" ]; then cargo build --workspace --locked; fi
    scenarios=(
      tests/tui/example-initial-prompt.json
      tests/tui/example-mock-smoke.json
      tests/tui/example-mock-multi-turn.json
      tests/tui/example-permission-commands.json
      tests/tui/example-sidebar-overflow.json
      tests/tui/example-interrupt-recovery.json
      tests/tui/example-crash-exit.json
      tests/tui/example-startup-resume-failure.json
      tests/tui/example-slash-feedback.json
      tests/tui/example-help-commands.json
      tests/tui/example-mock-process.json
    )
    export NEFOR_LUA_DEPENDENCIES_ROOT="${NEFOR_LUA_DEPENDENCIES_ROOT:-$repo/target/lua-dependencies}"
    config_dir="$repo/examples/nefor-agent"
    if [ -n "${NEFOR_TEST_DA_BINARY:-}" ]; then
      bun tools/stage-tui-local-package.ts "$repo" "$suite_dir" "$NEFOR_TEST_DA_BINARY"
      config_dir="$suite_dir/config"
      export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0="url.$repo.insteadOf"
      export GIT_CONFIG_VALUE_0="https://github.com/amenocturne/nefor.git" GIT_ALLOW_PROTOCOL=file
    fi
    # Prepare once using the same startup as the scenarios.
    NEFOR_DEV_DIR="$repo" NEFOR_CONFIG_DIR="$config_dir" NEFOR_DATA_DIR="$suite_dir/prepared" \
      "$target/debug/nefor" run --prepare-packages
    for scenario in "${scenarios[@]}"; do
      scenario_name="$(basename "$scenario" .json)"
      if [ -f "$suite_dir/$scenario_name.json" ]; then scenario="$suite_dir/$scenario_name.json"; fi
      data_dir="$suite_dir/$scenario_name"
      mkdir -p "$data_dir"
      cp -R "$suite_dir/prepared/." "$data_dir/"
      fast_mock=1
      if [ "$scenario_name" = "example-interrupt-recovery" ]; then fast_mock=0; fi
      tui-driver run-script "$scenario" \
        --repo-root "{{ justfile_directory() }}" \
        --artifacts-dir "{{ justfile_directory() }}/tmp/tui-driver-artifacts" \
        --env "NEFOR_DEV_DIR={{ justfile_directory() }}" \
        --env "NEFOR_CONFIG_DIR=$config_dir" \
        --env "NEFOR_DATA_DIR=$data_dir" \
        --env "CARGO_TARGET_DIR=$target" \
        --env "NEFOR_PREPARED_TESTS={{prepared}}" \
        --env "NEFOR_SESSIONS_DIR=$data_dir/sessions" \
        --env NEFOR_DEFAULT_PROVIDER=mock-plugin \
        --env NEFOR_DEFAULT_MODEL=mock-model \
        --env NEFOR_ENABLE_CHATGPT=0 \
        --env NEFOR_ENABLE_OLLAMA=0 \
        --env NEFOR_USE_REPO_PLUGIN_BINS=0 \
        --env "NEFOR_TEST_FAST_MOCK=$fast_mock" \
        --env "NEFOR_TEST_SIDEBAR_OVERFLOW=$([ "$scenario_name" = "example-sidebar-overflow" ] && echo 1 || echo 0)"
    done

# Run the offline black-box flow pack (see tests/flows/README.md).
[positional-arguments]
check-flows *ids:
    bun --no-env-file tests/flows/run.ts "$@"

# Backwards-compatible name for the full deterministic TUI scenario pack.
test-tui-smoke: test-tui-scenarios

# All local TUI confidence: renderer/unit coverage plus the real agent example scenarios.
test-tui-all: test-tui test-tui-scenarios

# TUI chat workflow, replay, autocomplete, and input integration tests.
test-tui-chat:
    cargo test -p nefor-tui --features full-tests --test chat_test -- --test-threads=1

# Build once, execute every deterministic target from prepared artifacts, then reuse the binaries for operational checks.
test-full timeout="7200": test-source-prerequisites check-test-lanes test-test-lanes-checker test-lua-dylibs test-install-routes test-package-release test-prune-worktrees
    #!/usr/bin/env bash
    set -euo pipefail
    repo="{{ justfile_directory() }}"
    mkdir -p "$repo/tmp"
    metadata="$(mktemp "$repo/tmp/prepared-test-metadata.XXXXXX")"
    trap 'rm -f "$metadata"' EXIT
    cargo metadata --no-deps --format-version 1 > "$metadata"
    just test-build-version
    echo "=== TEST LANE: full deterministic ==="
    cargo run --quiet -p nefor-cargo-test-harness -- --lane full "{{timeout}}"
    export NEFOR_CARGO_METADATA_FILE="$metadata"
    just test-release-bundle true
    just test-tui-scenarios true
    just test-docs
    just test-session-inspector

# Backwards-compatible name for the complete deterministic lane.
test-all timeout="7200":
    just test-full "{{timeout}}"

# Validate that a built workspace becomes a complete installable distribution.
test-release-bundle prepared="false" binaries="":
    #!/usr/bin/env bash
    set -euo pipefail
    repo="{{ justfile_directory() }}"
    target="${CARGO_TARGET_DIR:-$repo/target}"
    if [[ "$target" != /* ]]; then target="$repo/$target"; fi
    if [ "{{prepared}}" != "true" ]; then cargo build --workspace --locked; fi
    binaries="{{binaries}}"
    tools/test-release-bundle.sh "${binaries:-$target/debug}"

# Deterministic process-level checks kept separate from the fast default suite.
test-integration: test-release-bundle test-tui-scenarios

# Clippy across the workspace with warnings promoted to errors — matches CI.
lint:
    cargo clippy --workspace --all-targets -- -D warnings

# Format every Rust file with rustfmt, every markdown file with prettier.
fmt: fmt-rust
    npx --yes prettier@latest --write '**/*.md'

# Release build of the whole workspace into target/release/.
build:
    cargo build --workspace --release

# Validate locally installed prerequisites without downloading or installing anything.
preflight-source-install:
    tools/preflight-source-install.sh

# Prepare the example agent's declared Lua dependencies into a private platform-specific tree.
prepare-distribution-lua-dependencies tree="target/lua-dependencies":
    tools/prepare-lua-dependencies.sh lua/nefor-pm/nefor-pm-dev-1.rockspec lua/nefor-pm/dependencies.lock "{{tree}}"

# Build this checkout and copy a channel-neutral runtime without pruning sibling distributions.
# `expected_commit` lets an installer prove it is building the pm-resolved checkout.
install-source expected_commit command engine_dir mag_dir plugin_root build_target="target":
    #!/usr/bin/env bash
    set -euo pipefail
    cd "{{justfile_directory()}}"
    if [ -z "{{expected_commit}}" ]; then echo "expected_commit is required" >&2; exit 1; fi
    if [ "{{engine_dir}}" = "{{mag_dir}}" ] || [ "{{engine_dir}}" = "{{plugin_root}}" ] || [ "{{mag_dir}}" = "{{plugin_root}}" ]; then
      echo "engine_dir, mag_dir, and plugin_root must be distinct" >&2; exit 1
    fi
    if [ -n "{{expected_commit}}" ]; then
      actual_commit="$(git rev-parse --verify 'HEAD^{commit}')"
      expected="$(git rev-parse --verify '{{expected_commit}}^{commit}')"
      if [ "$actual_commit" != "$expected" ]; then
        echo "refusing runtime build: checkout HEAD $actual_commit != expected $expected" >&2
        exit 1
      fi
    fi
    just preflight-source-install
    just prepare-distribution-lua-dependencies "{{build_target}}/lua-dependencies"
    cargo build --workspace --release --locked --target-dir "{{build_target}}"
    release_dir="{{build_target}}/release"
    mkdir -p "{{engine_dir}}" "{{mag_dir}}" "{{plugin_root}}"
    install -m 0755 "$release_dir/nefor" "{{engine_dir}}/{{command}}"
    install -m 0755 "$release_dir/mag" "{{mag_dir}}/mag"
    plugins="$(tools/plugin-binaries.sh)"
    for name in $plugins; do
      install -m 0755 "$release_dir/$name" "{{plugin_root}}/$name"
    done
    echo "  {{engine_dir}}/{{command}}"
    echo "  {{mag_dir}}/mag"
    echo "  plugins -> {{plugin_root}}"

# Measure an explicit ref in a clean detached checkout; always runs cold then immediate warm and writes JSONL.
bench-build ref="HEAD" component="workspace" profile="dev" output="tmp/build-bench/results.jsonl":
    tools/bench-build.sh "{{ref}}" "{{component}}" "{{profile}}" "{{output}}"

# Focused version-stamp invalidation coverage for normal and linked Git worktrees.
test-build-version:
    tools/test-build-version.sh

# Opt-in optimized MAG compiler benchmark; writes a metadata-rich JSON report to stdout.
bench-mag *args:
    NEFOR_MAG_BENCH_BUILD_SOURCE_ROOT="$PWD" \
    NEFOR_MAG_BENCH_BUILD_SOURCE_REF="$(git rev-parse HEAD)" \
    NEFOR_MAG_BENCH_BUILD_SOURCE_TREE="$(git rev-parse 'HEAD^{tree}')" \
    NEFOR_MAG_BENCH_BUILD_SOURCE_DIRTY="$(if test -n "$(git status --porcelain)"; then echo true; else echo false; fi)" \
      cargo bench -p nefor-mag --bench mag_compile -- {{args}}

# MAG language/compiler tests, optionally filtered by ordinary Cargo test arguments.
test-mag *args:
    cargo test -p nefor-mag {{args}}

# Focused shipped-kernel tests, including graph lowering and deterministic capability execution.
test-mag-kernel *args:
    cargo test -p mag-plugin --features full-tests --test mag_plugin_full {{args}}

# Build the MAG command-line compiler used for focused workflow replays.
build-mag:
    cargo build -p nefor-mag --bin mag

# Browse aggregate byte anatomy for sessions in the resolved Nefor data directory.
inspect-sessions host="127.0.0.1" port="3939":
    NEFOR_SESSION_INSPECTOR_HOST={{host}} NEFOR_SESSION_INSPECTOR_PORT={{port}} bun tools/session-inspector/server.ts

# Focused backend and persistence-boundary tests for the session inspector.
test-session-inspector:
    bun test tools/session-inspector/server.test.ts

# Print the workspace package version from Cargo.toml.
version:
    @cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name=="nefor") | .version'

# Install a matching engine and example agent; safe preserves an existing config.
[positional-arguments]
install channel="source" mode="safe":
    #!/usr/bin/env bash
    set -eu
    if [[ "$1" == source && "$2" == safe && -n ${NEFOR_PRIVATE_SOURCE_REVISION:-} ]]; then
      just install-nefor source safe
      echo "Make sure ${PREFIX:-$HOME/.local}/bin is on PATH."
      exit 0
    fi
    just install-nefor "$1"
    if [[ "$1" == latest ]] && command -v brew >/dev/null 2>&1; then
      keg=$(brew --prefix amenocturne/tap/nefor)
      just install-example "$2" "$keg/bin/nefor" "$keg/share/nefor/examples/nefor-agent"
    else
      just install-example "$2"
      echo "Make sure ${PREFIX:-$HOME/.local}/bin is on PATH."
    fi

# Install nefor for `channel`: source (cargo build) | latest (brew if available, else stable tarball) | nightly (rolling tarball). Plugins land in ~/.local/share/nefor/bin; only `nefor` goes on PATH (or wherever brew puts it). Cleans up binaries left by older install layouts.
[positional-arguments]
install-nefor channel="source" source_config="":
    #!/usr/bin/env bash
    set -eu
    PREFIX="${PREFIX:-$HOME/.local}"
    LIBEXEC_ROOT="$HOME/.local/share/nefor"
    LIBEXEC_BIN="$LIBEXEC_ROOT/bin"
    repo="{{justfile_directory()}}"

    # Clean up plugin commands left on PATH by older installs.
    remove_old_layout_bins() {
      local name
      for name in openai-provider tool-gate basic-tools git-worktree reasoner-graph \
                  nefor-tui mock-plugin generic-provider generic-tool \
                  nefor-combinators chatgpt-provider mag mag-plugin; do
        if [ -e "$PREFIX/bin/$name" ]; then
          rm -f "$PREFIX/bin/$name"
          echo "  removed stale $PREFIX/bin/$name (old install layout)"
        fi
      done
    }

    # $@ = the bins this install just wrote. Anything else in $LIBEXEC_BIN
    # is from an older nefor (renamed/removed plugins). External packages such
    # as `da` live below the package manager's plugins root.
    prune_libexec_bin() {
      local keep=" $* " f name
      for f in "$LIBEXEC_BIN"/*; do
        [ -e "$f" ] || continue
        name=$(basename "$f")
        case "$keep" in
          *" $name "*) ;;
          *) rm -f "$f"; echo "  removed stale $LIBEXEC_BIN/$name" ;;
        esac
      done
    }

    descriptor="$LIBEXEC_ROOT/.nefor-private-install.json"
    example="$LIBEXEC_ROOT/runtime/examples/nefor-agent"
    revoke_private_source() {
      rm -f "$descriptor" "$example/.nefor-private-tui"
    }

    install_tarball() {
      # Args: $1 = release tag (e.g. v0.1.5 or "nightly")
      local tag="$1"
      local os arch target
      case "$(uname -s)" in
        Darwin) os=apple-darwin ;;
        Linux)  os=unknown-linux-gnu ;;
        *) echo "unsupported OS: $(uname -s)"; exit 1 ;;
      esac
      case "$(uname -m)" in
        arm64|aarch64) arch=aarch64 ;;
        x86_64|amd64)  arch=x86_64 ;;
        *) echo "unsupported arch: $(uname -m)"; exit 1 ;;
      esac
      target="${arch}-${os}"
      local url="https://github.com/amenocturne/nefor/releases/download/${tag}/nefor-${target}.tar.gz"
      mkdir -p "$repo/tmp"
      local tmp
      tmp=$(mktemp -d "$repo/tmp/artifact-install.XXXXXX")
      trap "rm -rf -- $(printf '%q' "$tmp")" EXIT
      local bundle="$tmp/nefor-$target"
      echo "Downloading $url..."
      curl -fsSL "$url" -o "$tmp/nefor.tar.gz"
      tar -xzf "$tmp/nefor.tar.gz" -C "$tmp"
      "$repo/tools/stamp-example-packages.sh" --check \
        "$bundle/share/nefor/runtime/examples/nefor-agent/config/packages.lua" "$bundle/bin/nefor"
      "$repo/tools/stamp-example-packages.sh" --user-install \
        "$bundle/share/nefor/runtime/examples/nefor-agent/config/packages.lua"
      remove_old_layout_bins
      mkdir -p "$PREFIX/bin" "$LIBEXEC_BIN"
      revoke_private_source
      if [[ -L "$PREFIX/bin/nefor" ]]; then rm -f "$PREFIX/bin/nefor"; fi
      install -m 0755 "$tmp/nefor-${target}/bin/nefor" "$PREFIX/bin/nefor"
      install -m 0755 "$tmp/nefor-${target}/bin/mag" "$PREFIX/bin/mag"
      echo "  $PREFIX/bin/nefor"
      echo "  $PREFIX/bin/mag"
      rm -rf "$LIBEXEC_ROOT/runtime"
      cp -R "$tmp/nefor-${target}/share/nefor/runtime" "$LIBEXEC_ROOT/runtime"
      local installed=""
      for bin in "$tmp/nefor-${target}/share/nefor/plugins/"*; do
        install -m 0755 "$bin" "$LIBEXEC_BIN/$(basename "$bin")"
        echo "  $LIBEXEC_BIN/$(basename "$bin")"
        installed="$installed $(basename "$bin")"
      done
      prune_libexec_bin $installed
    }

    case "{{channel}}" in
      source)
        revoke_private_source
        just preflight-source-install
        cd "$repo"
        revision=$(git rev-parse --verify HEAD)
        config=${XDG_CONFIG_HOME:-$HOME/.config}/nefor
        private_revision=
        # Never opt a retained config in, even if it is byte-identical old stock.
        if [[ "${2:-}" == safe && -z ${NEFOR_CONFIG_DIR:-} && ! -e "$config" && ! -L "$config" ]]; then
          private_revision=${NEFOR_PRIVATE_SOURCE_REVISION:-}
        fi
        if [[ -n "$private_revision" && "$private_revision" != "$revision" ]]; then
          echo "Private source opt-in does not match HEAD $revision." >&2
          exit 1
        fi
        just prepare-distribution-lua-dependencies "target/lua-dependencies"
        NEFOR_BUILD_REVISION="$revision" cargo build --workspace --release --locked --target-dir target
        mkdir -p "$repo/tmp"
        stage=$(mktemp -d "$repo/tmp/source-install.XXXXXX")
        cache= metadata= entry= marking=
        trap 'if [[ -n "$marking" ]]; then rm -f "$config/.nefor-private-tui" "$example/.nefor-private-tui"; fi
              rm -rf "$stage" ${cache:+"$cache"} ${metadata:+"$metadata"} ${entry:+"$entry"}' EXIT
        plugins=$(tools/plugin-binaries.sh)
        if [[ -n "$private_revision" ]]; then
          data=${NEFOR_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/nefor}
          if [[ $HOME != /* || $PREFIX != /* || $config != /* || $config == *[';?']* ||
                $data != /* || $data == *[';?']* ]]; then
            echo 'Private source install requires absolute HOME, PREFIX and a supported config path.' >&2
            exit 1
          fi
          mkdir -p "$data"
          cache=$(mktemp -d "$data/.prepare-private-source.XXXXXX")
          bash tools/prepare-private-source-install.sh "$revision" "$stage" target/release "$data" "$cache" $plugins
        else
          cp -R examples/nefor-agent "$stage/nefor-agent"
          rm -f "$stage/nefor-agent/.nefor-private-tui"
          tools/stamp-example-packages.sh "$stage/nefor-agent/config/packages.lua" "$revision"
          tools/stamp-example-packages.sh --check "$stage/nefor-agent/config/packages.lua" target/release/nefor
          tools/stamp-example-packages.sh --user-install "$stage/nefor-agent/config/packages.lua"
        fi
        remove_old_layout_bins
        mkdir -p "$PREFIX/bin" "$LIBEXEC_BIN"
        if [[ -L "$PREFIX/bin/nefor" ]]; then rm -f "$PREFIX/bin/nefor"; fi
        install -m 0755 "target/release/nefor" "$PREFIX/bin/nefor"
        install -m 0755 "target/release/mag" "$PREFIX/bin/mag"
        echo "  $PREFIX/bin/nefor"
        echo "  $PREFIX/bin/mag"
        # Derive runtime plugins from packages physically under plugins/.
        # Target names, not crate directories, are authoritative: the MAG
        # runtime directory is `mag`, while its binary is `mag-plugin`.
        rm -rf "$LIBEXEC_ROOT/runtime"
        mkdir -p "$LIBEXEC_ROOT/runtime"
        if [[ -n "$private_revision" ]]; then
          cp -R "$stage/references/"{lua,mag,plugins} "$LIBEXEC_ROOT/runtime/"
        else
          cp -R lua plugins "$LIBEXEC_ROOT/runtime/"
        fi
        mkdir -p "$LIBEXEC_ROOT/runtime/examples"
        cp -R "$stage/nefor-agent" "$LIBEXEC_ROOT/runtime/examples/"
        cp -R "target/lua-dependencies" "$LIBEXEC_ROOT/runtime/lua-dependencies"
        if [[ -n "$private_revision" ]]; then
          for file in "$stage/private-bin/"*; do
            install -m 0755 "$file" "$LIBEXEC_BIN/$(basename "$file")"
          done
          prune_libexec_bin $plugins nefor-engine nefor-connector nefor-launcher
          just install-example fresh "$PREFIX/bin/nefor" "$example"
          chmod -R u+w "$config"
          diff -r "$example" "$config"

          # Reserve both namespaces without replacing anything user-owned.
          mkdir "$data/package-loader"
          if ! mkdir "$data/packages"; then rmdir "$data/package-loader"; exit 1; fi
          mv "$cache/package-loader/commit-$revision" "$data/package-loader/"
          for path in "$cache/packages/"*; do mv "$path" "$data/packages/"; done

          metadata=$(mktemp -d "$LIBEXEC_ROOT/.publish-source.XXXXXX")
          entry=$(mktemp -d "$PREFIX/bin/.publish-source.XXXXXX")
          install -m 0444 "$stage/.nefor-private-install.json" "$metadata/descriptor"
          ln -s "$LIBEXEC_BIN/nefor-launcher" "$entry/nefor"
          marking=1
          (set -C; printf 'nefor-private-tui/v1\n' > "$example/.nefor-private-tui")
          chmod 0444 "$example/.nefor-private-tui"
          (set -C; printf 'nefor-private-tui/v1\n' > "$config/.nefor-private-tui")
          # The descriptor is the final gate. Until it exists the launcher execs raw.
          mv -f "$entry/nefor" "$PREFIX/bin/nefor"
          mv -f "$metadata/descriptor" "$descriptor"
          marking=
        else
          for name in $plugins; do
            install -m 0755 "target/release/$name" "$LIBEXEC_BIN/$name"
            echo "  $LIBEXEC_BIN/$name"
          done
          prune_libexec_bin $plugins
          if [[ "${2:-}" == safe ]]; then just install-example safe; fi
        fi
        ;;
      latest)
        if command -v brew >/dev/null 2>&1; then
          echo "Installing nefor via brew (amenocturne/tap)..."
          brew install amenocturne/tap/nefor
        else
          echo "brew not on PATH; falling back to stable tarball download."
          tag=$(curl -fsSL "https://api.github.com/repos/amenocturne/nefor/releases/latest" \
                | grep -E '"tag_name"' | head -1 | sed -E 's/.*"tag_name": *"([^"]+)".*/\1/')
          if [ -z "$tag" ]; then
            echo "Could not resolve latest release tag from GitHub API."
            exit 1
          fi
          install_tarball "$tag"
        fi
        ;;
      nightly)
        install_tarball nightly
        ;;
      *)
        echo "unknown channel '{{channel}}'; expected source | latest | nightly"
        exit 1
        ;;
    esac

# Copy a stamped example agent from the installed distribution, never the checkout.
[positional-arguments]
install-example mode="safe" engine="" example="":
    #!/usr/bin/env bash
    set -eu
    DEST="${XDG_CONFIG_HOME:-$HOME/.config}/nefor"
    engine="${2:-${PREFIX:-$HOME/.local}/bin/nefor}"
    example="${3:-$HOME/.local/share/nefor/runtime/examples/nefor-agent}"
    case "$1" in
      safe|force|fresh) ;;
      *) echo 'Expected safe, force or fresh.' >&2; exit 2 ;;
    esac
    if [[ -e "$DEST" || -L "$DEST" ]] && [[ "$1" = safe ]]; then
      echo "  $DEST already exists; leaving it alone."
      exit 0
    fi
    test -f "$example/init.lua" || { echo "Missing installed example agent at $example. Run 'just install source' or use a matching release bundle." >&2; exit 1; }
    "{{justfile_directory()}}/tools/stamp-example-packages.sh" --check "$example/config/packages.lua" "$engine"
    # Standalone copies must not carry a previously published activation marker.
    if [[ -e "$example/.nefor-private-tui" || -L "$example/.nefor-private-tui" ]]; then
      echo 'Refusing to copy an activated template; run a fresh source install.' >&2
      exit 1
    fi
    if [[ "$1" = force ]]; then rm -rf "$DEST"; fi
    if [[ "$1" == fresh ]]; then
      mkdir -p "$(dirname "$DEST")"
      mkdir "$DEST"
      if ! cp -R "$example/." "$DEST/"; then rm -rf "$DEST"; exit 1; fi
    else
      mkdir -p "$DEST"
      cp -R "$example/." "$DEST/"
    fi
    echo "  $DEST (copied from $example)"

# Remove the entire target/ directory. Next build is a full cold compile.
clean:
    cargo clean

# Focused MAG plugin target through prepared, signed binaries and the watchdog.
test-mag-plugin target="mag_plugin_default" *args:
    #!/usr/bin/env bash
    set -euo pipefail
    repo="$PWD"
    mkdir -p tmp/prepared-tests
    artifacts="$(mktemp -d "$repo/tmp/prepared-tests/mag-plugin.XXXXXX")"
    cargo build -p nefor-test-watchdog --message-format=json-render-diagnostics > "$artifacts/helpers.jsonl"
    cargo test -p mag-plugin --features full-tests --test {{target}} --no-run --message-format=json-render-diagnostics > "$artifacts/tests.jsonl"
    cat "$artifacts/helpers.jsonl" "$artifacts/tests.jsonl" | jq -r 'select(.executable != null) | .executable' | sort -u > "$artifacts/executables.txt"
    chmod a-w "$artifacts/executables.txt"
    if [[ "$(uname -s)" == Darwin ]]; then
        while IFS= read -r path; do codesign --force --sign - "$path"; codesign --verify --strict "$path"; done < "$artifacts/executables.txt"
    fi
    watchdog="$(jq -r 'select(.target.name == "nefor-test-watchdog" and .executable != null) | .executable' "$artifacts/helpers.jsonl")"
    test_bin="$(jq -r 'select(.profile.test == true and .executable != null) | .executable' "$artifacts/tests.jsonl")"
    "$watchdog" --phase mag-plugin --working-directory "$repo/plugins/mag" --artifact-root "$artifacts" -- "$test_bin" {{args}}
    if [[ "$(uname -s)" == Darwin ]]; then
        while IFS= read -r path; do codesign --verify --strict "$path"; done < "$artifacts/executables.txt"
    fi

# Focused basic-tools target through prepared, signed binaries and the watchdog.
test-basic-tools target="basic_tools_default" *args:
    #!/usr/bin/env bash
    set -euo pipefail
    repo="$PWD"
    mkdir -p tmp/prepared-tests
    artifacts="$(mktemp -d "$repo/tmp/prepared-tests/basic-tools.XXXXXX")"
    cargo build -p nefor-test-watchdog --message-format=json-render-diagnostics > "$artifacts/helpers.jsonl"
    cargo test -p basic-tools-plugin --features full-tests --test {{target}} --no-run --message-format=json-render-diagnostics > "$artifacts/tests.jsonl"
    cat "$artifacts/helpers.jsonl" "$artifacts/tests.jsonl" | jq -r 'select(.executable != null) | .executable' | sort -u > "$artifacts/executables.txt"
    chmod a-w "$artifacts/executables.txt"
    if [[ "$(uname -s)" == Darwin ]]; then
        while IFS= read -r path; do codesign --force --sign - "$path"; codesign --verify --strict "$path"; done < "$artifacts/executables.txt"
    fi
    watchdog="$(jq -r 'select(.target.name == "nefor-test-watchdog" and .executable != null) | .executable' "$artifacts/helpers.jsonl")"
    test_bin="$(jq -r 'select(.profile.test == true and .executable != null) | .executable' "$artifacts/tests.jsonl")"
    "$watchdog" --phase basic-tools --working-directory "$repo/plugins/basic-tools" --artifact-root "$artifacts" -- "$test_bin" {{args}}
    if [[ "$(uname -s)" == Darwin ]]; then
        while IFS= read -r path; do codesign --verify --strict "$path"; done < "$artifacts/executables.txt"
    fi

# Separate-process canonical compaction acceptance, with deterministic native mock only.
test-compaction: build-headless
    just test-engine compaction_process

# Pair a source configuration directory with the candidate snapshot parser and lazy MAG factories.
test-source-config config:
    NEFOR_SOURCE_CONFIG="{{config}}" just test-mag-plugin compaction_bridge source_config

# Bounded prerequisite/discovery/download failure coverage (no public network).
test-source-prerequisites:
    bun test --timeout 20000 tools/source-prerequisites.test.ts

# Opt-in actual source install with empty user settings/cache and private destinations.
accept-source-install revision scratch:
    tools/accept-source-install.sh "{{revision}}" "{{scratch}}"

# Build and archive a native runtime from a committed revision into an absent directory.
package target output revision="HEAD":
    uv run --no-project python -B tools/package-release.py "{{target}}" "{{output}}" "{{revision}}"

# Exercise relocated native HTTPS with trusted/untrusted local peers; optional public system trust.
test-runtime-transport engine runtime scratch *args:
    uv run --no-project python -B tools/runtime-native-transport.py "{{engine}}" "{{runtime}}" "{{scratch}}" {{args}}

# Offline package command, inventory and native closure checks.
test-package-release *args:
    tools/test-package-release.sh {{args}}
