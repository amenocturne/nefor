#!/usr/bin/env bash
set -euo pipefail
cd "$NEFOR_FLOW_WORKSPACE"
NEFOR_FLOW_BUGS=1 "$NEFOR_FLOW_BIN"
printf '\nOverload session exited cleanly.\n'
exec "$NEFOR_FLOW_BIN" 'Trigger abnormal exit'
