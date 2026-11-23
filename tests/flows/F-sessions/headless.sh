#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"

mkdir session-origin session-relocated
(
  cd session-origin
  NEFOR_DEFAULT_MODEL=opening-model "$NEFOR_FLOW_BIN" run --frontend cli \
    --prompt 'Save the copper lantern' --format json
) > seed.json
session_id=$(jq -er '.session_id | strings | select(length > 0)' seed.json)
jq -e '.answer | endswith("Model: opening-model")' seed.json
cd session-relocated
flow_assert F-sessions-04 "$NEFOR_FLOW_BIN" run --frontend cli --resume "$session_id" \
  --prompt 'Recall the saved item' --format json > resumed.json
flow_assert F-sessions-04 jq -e '.answer | startswith("Recalled copper lantern once.")' resumed.json
flow_assert F-sessions-05 jq -e --arg id "$session_id" '.session_id == $id' resumed.json
flow_assert F-sessions-07 jq -e '.answer | endswith("Origin: session-origin")' resumed.json
flow_assert F-sessions-06 jq -e '.answer | contains("Model: opening-model.")' resumed.json
"$NEFOR_FLOW_BIN" run --frontend cli --prompt 'Save the copper lantern' --format json > fresh.json
jq -e '.answer | endswith("Model: mock-model")' fresh.json
