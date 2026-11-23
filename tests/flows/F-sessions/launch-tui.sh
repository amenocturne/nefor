#!/usr/bin/env bash
set -euo pipefail
cd "$NEFOR_FLOW_WORKSPACE"
"$NEFOR_FLOW_BIN" run
exec "$NEFOR_FLOW_BIN" run --resume missing-flow-session
