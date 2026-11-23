#!/usr/bin/env bash
set -euo pipefail
cd "$NEFOR_FLOW_WORKSPACE"
"$NEFOR_FLOW_BIN" run
printf '\nOverload session exited cleanly.\n'
exec "$NEFOR_FLOW_BIN" run --prompt 'Trigger abnormal exit'
