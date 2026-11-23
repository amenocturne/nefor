#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"

flow_assert F-startup-08 "$NEFOR_FLOW_BIN" run --help > help.txt
flow_assert F-startup-08 grep -Fq -- 'Usage: nefor run' help.txt

status=0
"$NEFOR_FLOW_BIN" run --mode flow-invalid-mode > invalid.out 2> invalid.err || status=$?
flow_assert F-startup-09 test "$status" -ne 0
flow_assert F-startup-09 grep -Fq 'invalid startup mode: flow-invalid-mode' invalid.err

flow_assert F-startup-05 "$NEFOR_FLOW_BIN" run --prepare-packages > prepare.txt
flow_assert F-startup-05 test -z "$(find "$NEFOR_SESSIONS_DIR" -type f -name '*.jsonl' -print 2>/dev/null || true)"

# Exercise the bundled default mock, not the provider selected for the rest of this flow.
(
  unset NEFOR_MOCK_PROVIDER_SCRIPT NEFOR_DEFAULT_PROVIDER NEFOR_DEFAULT_MODEL
  flow_assert F-startup-01 "$NEFOR_FLOW_BIN" run --frontend cli \
    --prompt 'the secret key is DefaultMockFlow' --format json
) > default.json
flow_assert F-startup-01 jq -e '.answer | contains("secret key is now")' default.json

cp -R "$NEFOR_CONFIG_DIR" "$NEFOR_FLOW_WORKSPACE/local-config"
export NEFOR_CONFIG_DIR="$NEFOR_FLOW_WORKSPACE/local-config"
printf 'return { model = "flow-local-model" }\n' > "$NEFOR_CONFIG_DIR/config/local.lua"
export NEFOR_DEFAULT_MODEL=flow-environment-model
flow_assert F-startup-07 "$NEFOR_FLOW_BIN" run --frontend cli \
  --prompt 'Which model is running?' --format json > model.json
flow_assert F-startup-07 jq -e '.answer == "Requested model: flow-local-model"' model.json

flow_assert F-startup-12 "$NEFOR_FLOW_BIN" run --frontend cli --mode safe \
  --prompt 'Start the example' --format json > safe.json
flow_assert F-startup-12 jq -e '.answer == "Startup turn answered."' safe.json

status=0
"$NEFOR_FLOW_BIN" run --frontend cli --mode safe --prompt 'Request a write' --format json > approval.json || status=$?
flow_assert F-startup-13 test "$status" -ne 0
flow_assert F-startup-13 jq -e '.error.message | contains("interactive approval")' approval.json

printf 'return { model =\n' > "$NEFOR_CONFIG_DIR/config/local.lua"
status=0
"$NEFOR_FLOW_BIN" run --frontend cli --prompt 'Start the example' > broken.out 2> broken.err || status=$?
flow_assert F-startup-06 test "$status" -ne 0
flow_assert F-startup-06 grep -Fq 'config/local.lua:' broken.err
