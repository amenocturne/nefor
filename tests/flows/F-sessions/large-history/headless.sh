#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"

"$NEFOR_FLOW_BIN" exec --one-shot --json 'Save page 1' > seed.json
session_id=$(flow_session seed.json)
for page in 2 3; do
  "$NEFOR_FLOW_BIN" exec --one-shot --json resume "$session_id" \
    "Save page $page" > "page-$page.json"
done
flow_assert F-sessions-04 "$NEFOR_FLOW_BIN" exec --one-shot --json resume "$session_id" \
  'Check the saved pages' > resumed.json
flow_assert F-sessions-04 flow_answer '.answer == "All three pages restored in order."' resumed.json
