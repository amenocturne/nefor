#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_PROVIDER"
# Replace only this frontend's staged classifier, before the first launch.
install -m 755 "$NEFOR_FLOW_DIR/failing-da.sh" "$NEFOR_FLOW_WORKSPACE/failing-da"
rm "$NEFOR_FLOW_DA_LINK"
ln -s "$NEFOR_FLOW_WORKSPACE/failing-da" "$NEFOR_FLOW_DA_LINK"
"$NEFOR_FLOW_BIN" run --frontend cli --mode yolo --format json \
  --prompt 'Review workflow failure' > "$NEFOR_FLOW_DATA/classifier.json"
flow_assert F-approval-16 jq -e '.answer | contains("command could not be classified") and contains("approval fixture classifier failure")' "$NEFOR_FLOW_DATA/classifier.json"
flow_assert F-approval-16 test ! -e "$NEFOR_FLOW_WORKSPACE/approval-failure.txt"
