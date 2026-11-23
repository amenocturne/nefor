#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_PROVIDER"
repo=$(cd "$NEFOR_FLOW_DIR/../../.." && pwd -P)
# Stage the faulting executable in an isolated copy before launching Nefor.
mkdir -p "$NEFOR_FLOW_DATA/faulting-classifier"
bun "$repo/tools/stage-tui-local-package.ts" "$repo" "$NEFOR_FLOW_DATA/faulting-classifier" "$NEFOR_FLOW_DIR/failing-da.sh"
export NEFOR_CONFIG_DIR="$NEFOR_FLOW_DATA/faulting-classifier/config"
"$NEFOR_FLOW_BIN" run --frontend cli --mode yolo --format json \
  --prompt 'Review workflow failure' > "$NEFOR_FLOW_DATA/classifier.json"
flow_assert F-approval-16 jq -e '.answer | contains("command could not be classified") and contains("approval fixture classifier failure")' "$NEFOR_FLOW_DATA/classifier.json"
flow_assert F-approval-16 test ! -e "$NEFOR_FLOW_WORKSPACE/approval-failure.txt"
