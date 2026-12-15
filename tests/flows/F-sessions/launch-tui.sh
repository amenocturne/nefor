#!/usr/bin/env bash
set -euo pipefail
cd "$NEFOR_FLOW_WORKSPACE"
bash "$NEFOR_DEV_DIR/tests/tui/run-nefor-under-test.sh" --supervised
exec "$NEFOR_FLOW_BIN" resume missing-flow-session
