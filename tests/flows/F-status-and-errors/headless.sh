#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"

status=0
"$NEFOR_FLOW_BIN" run --frontend cli --prompt 'Trigger provider overload' --format json > failure.json || status=$?
flow_assert F-status-and-errors-09 test "$status" -ne 0
flow_assert F-status-and-errors-09 jq -e '.status == "error" and (.error.message | contains("provider is overloaded"))' failure.json
