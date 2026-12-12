#!/usr/bin/env bash
set -euo pipefail
repo=$1
prepared=$2
target="${CARGO_TARGET_DIR:-$repo/target}"
if [[ "$target" != /* ]]; then target="$repo/$target"; fi
if ! command -v tui-driver >/dev/null 2>&1; then
  echo "tui-driver is not installed; use this environment's managed installation" >&2
  exit 127
fi
mkdir -p "${repo}/tmp"
suite_dir="$(mktemp -d "${repo}/tmp/tui-driver-suite.XXXXXX")"
trap 'rm -rf "$suite_dir"' EXIT
rm -rf "${repo}/tmp/tui-driver-artifacts"
if [ "${prepared}" != "true" ]; then cargo build --workspace --locked; fi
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
NEFOR_TEST_MAG_DIR=$(bun tools/example-package-fixtures.ts "$repo")
export NEFOR_TEST_MAG_DIR
fixture_env=()
if [ -n "${NEFOR_TEST_DA_BINARY:-}" ]; then
  bun tools/stage-tui-local-package.ts "$repo" "$suite_dir" "$NEFOR_TEST_DA_BINARY"
  config_dir="$suite_dir/config"
  export NEFOR_TEST_EXAMPLE_FIXTURE="$suite_dir/local-da-fixture.lua"
  fixture_env=(--env "NEFOR_TEST_EXAMPLE_FIXTURE=$NEFOR_TEST_EXAMPLE_FIXTURE")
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
    --repo-root "${repo}" \
    --artifacts-dir "${repo}/tmp/tui-driver-artifacts" \
    --env "NEFOR_TEST_MAG_DIR=$NEFOR_TEST_MAG_DIR" \
    --env "NEFOR_DEV_DIR=${repo}" \
    --env "NEFOR_CONFIG_DIR=$config_dir" \
    --env "NEFOR_DATA_DIR=$data_dir" \
    --env "CARGO_TARGET_DIR=$target" \
    --env "NEFOR_PREPARED_TESTS=${prepared}" \
    --env "NEFOR_SESSIONS_DIR=$data_dir/sessions" \
    --env NEFOR_DEFAULT_PROVIDER=mock-plugin \
    --env NEFOR_DEFAULT_MODEL=mock-model \
    --env NEFOR_ENABLE_CHATGPT=0 \
    --env NEFOR_ENABLE_OLLAMA=0 \
    ${fixture_env[@]+"${fixture_env[@]}"} \
    --env NEFOR_USE_REPO_PLUGIN_BINS=0 \
    --env "NEFOR_TEST_FAST_MOCK=$fast_mock" \
    --env "NEFOR_TEST_SIDEBAR_OVERFLOW=$([ "$scenario_name" = "example-sidebar-overflow" ] && echo 1 || echo 0)"
done
