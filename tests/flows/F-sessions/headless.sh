#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"

mkdir session-origin session-relocated
(
  cd session-origin
  NEFOR_DEFAULT_MODEL=opening-model "$NEFOR_FLOW_BIN" exec --one-shot --json \
    'Save the copper lantern'
) > seed.json
session_id=$(flow_session seed.json)
flow_answer '.answer | endswith("Model: opening-model")' seed.json
cd session-relocated
flow_assert F-sessions-04 "$NEFOR_FLOW_BIN" exec --one-shot --json resume "$session_id" \
  'Recall the saved item' > resumed.json
flow_assert F-sessions-04 flow_answer '.answer | startswith("Recalled copper lantern once.")' resumed.json
flow_assert F-sessions-05 test "$(flow_session resumed.json)" = "$session_id"
flow_assert F-sessions-07 flow_answer '.answer | endswith("Origin: session-origin")' resumed.json
flow_assert F-sessions-06 flow_answer '.answer | contains("Model: opening-model.")' resumed.json
"$NEFOR_FLOW_BIN" exec --one-shot --json 'Save the copper lantern' > fresh.json
flow_answer '.answer | endswith("Model: mock-model")' fresh.json
