#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"

status=0
"$NEFOR_FLOW_BIN" exec --one-shot --json 'Trigger provider overload' > failure.json || status=$?
flow_assert F-status-and-errors-09 test "$status" -eq 1
flow_turn failure.json > failed-turn.json
flow_assert F-status-and-errors-09 jq -e '
  (.status | strings | length > 0) and .status != "success" and
  (.error | tostring | contains("provider is overloaded"))
' failed-turn.json
