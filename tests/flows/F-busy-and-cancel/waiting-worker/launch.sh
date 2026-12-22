#!/usr/bin/env bash
set -euo pipefail
"$NEFOR_FLOW_BIN" --permission-mode yolo
# Each worker was asked twice, and none again once it or everything was stopped.
diff worker-calls.txt - <<'CALLS'
otter user
otter tool
heron user
heron tool
egret user
egret tool
CALLS
