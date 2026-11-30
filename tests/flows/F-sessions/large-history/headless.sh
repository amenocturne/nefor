#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"

"$NEFOR_FLOW_BIN" run --frontend cli --prompt 'Save page 1' --format json > seed.json
session_id=$(jq -er '.session_id' seed.json)
for page in 2 3; do
  "$NEFOR_FLOW_BIN" run --frontend cli --resume "$session_id" \
    --prompt "Save page $page" --format json > "page-$page.json"
done
flow_assert F-sessions-04 "$NEFOR_FLOW_BIN" run --frontend cli --resume "$session_id" \
  --prompt 'Check the saved pages' --format json > resumed.json
flow_assert F-sessions-04 jq -e '.answer == "All three pages restored in order."' resumed.json
