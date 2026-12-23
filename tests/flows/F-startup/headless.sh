#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
bash "$NEFOR_FLOW_DIR/packages.sh"

flow_assert F-startup-08 "$NEFOR_FLOW_BIN" exec --help > help.txt
flow_assert F-startup-08 grep -Fq -- 'Usage: nefor exec' help.txt

status=0
"$NEFOR_FLOW_BIN" exec --one-shot --json --permission-mode flow-invalid-mode probe > invalid.out 2> invalid.err || status=$?
flow_assert F-startup-09 test "$status" -eq 2
flow_assert F-startup-09 grep -Fq 'flow-invalid-mode' invalid.err

status=0
"$NEFOR_FLOW_BIN" --permission-mode flow-invalid-mode > terminal.out 2> terminal.err || status=$?
flow_assert F-startup-09 test "$status" -eq 2
flow_assert F-startup-09 grep -Fq 'flow-invalid-mode' terminal.err

flow_assert F-startup-05 "$NEFOR_FLOW_BIN" --prepare-packages > prepare.txt
flow_assert F-startup-05 test -z "$(find "$NEFOR_SESSIONS_DIR" -type f -name '*.jsonl' -print 2>/dev/null || true)"

flow_assert F-startup-10 bun --no-env-file "$NEFOR_FLOW_DIR/server.ts"

cp -R "$NEFOR_CONFIG_DIR" "$NEFOR_FLOW_WORKSPACE/local-config"
export NEFOR_CONFIG_DIR="$NEFOR_FLOW_WORKSPACE/local-config"
printf 'return { model = "flow-local-model" }\n' > "$NEFOR_CONFIG_DIR/config/local.lua"
export NEFOR_DEFAULT_MODEL=flow-environment-model
flow_assert F-startup-07 "$NEFOR_FLOW_BIN" exec --one-shot --json \
  'Which model is running?' > model.json
flow_assert F-startup-07 flow_answer '.answer == "Requested model: flow-local-model"' model.json

reject_safe() {
  local status=0
  "$NEFOR_FLOW_BIN" exec --one-shot --json --permission-mode safe "$1" > safe.out 2> safe.err || status=$?
  test "$status" -eq 2 && test ! -s safe.out &&
    grep -qi 'manual approval' safe.err && grep -q auto safe.err && grep -q yolo safe.err
}
flow_assert F-startup-12 reject_safe 'Start the example'
flow_assert F-startup-13 reject_safe 'Request a write'
flow_assert F-startup-13 test ! -e startup-write.txt

local_config="$NEFOR_CONFIG_DIR/config/local.lua"
reject_local_config() {
  local status=0
  "$NEFOR_FLOW_BIN" exec --one-shot 'Start the example' > broken.out 2> broken.err || status=$?
  test "$status" -eq 2 && test ! -s broken.out && test "$(wc -l < broken.err)" -eq 1
}
printf 'return { model =\n' > "$local_config"
flow_assert F-startup-06 reject_local_config
flow_assert F-startup-06 grep -Eq '^nefor: invalid_local_config: .*config/local[.]lua:' broken.err
status=0
"$NEFOR_FLOW_BIN" > broken-terminal.out 2> broken-terminal.err || status=$?
flow_assert F-startup-06 test "$status" -eq 2
flow_assert F-startup-06 test ! -s broken-terminal.out
flow_assert F-startup-06 grep -Eq '^nefor: invalid_local_config: .*config/local[.]lua:' broken-terminal.err
printf 'return false\n' > "$local_config"
flow_assert F-startup-06 reject_local_config
flow_assert F-startup-06 grep -Fxq "nefor: invalid_local_config: $local_config: must return a table" broken.err

printf 'error("local override rejected", 0)\n' > "$local_config"
flow_assert F-startup-06 reject_local_config
flow_assert F-startup-06 grep -Fxq "nefor: invalid_local_config: $local_config: local override rejected" broken.err
printf '%s\n' 'error("first\r\nsecond\nthird", 0)' > "$local_config"
flow_assert F-startup-06 reject_local_config
flow_assert F-startup-06 grep -Fxq "nefor: invalid_local_config: $local_config: first\r\nsecond\nthird" broken.err
printf 'error(setmetatable({}, { __tostring = function() error("unexpected coercion") end }))\n' > "$local_config"
flow_assert F-startup-06 reject_local_config
flow_assert F-startup-06 grep -Fxq "nefor: invalid_local_config: $local_config: threw a table error" broken.err

printf '%s\n' 'return { extra_providers = { [1] = { kind = "mock", name = "first" }, [3] = { kind = "mock", name = "third" } } }' > "$local_config"
flow_assert F-startup-06 reject_local_config
flow_assert F-startup-06 grep -Fxq 'nefor: invalid_setting: config/local.lua: `extra_providers` must be a list of providers, each with a name and a kind (config/providers.lua)' broken.err

# The normal runs above use the real example agent's wiring. Remove just the
# mock provider's selection callback from the disposable copy and boot again.
printf 'return {}\n' > "$NEFOR_CONFIG_DIR/config/local.lua"
status=0
NEFOR_FLOW_DROP_PROVIDER_SELECTION=1 "$NEFOR_FLOW_BIN" exec --one-shot 'Start the example' > missing-selection.out 2> missing-selection.err || status=$?
flow_assert F-startup-06 test "$status" -eq 2
flow_assert F-startup-06 grep -Fxq 'nefor: invalid_setting: provider.spawn_spec: opts.selected_provider must be a function' missing-selection.err
