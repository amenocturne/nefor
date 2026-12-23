#!/usr/bin/env bash
set -euo pipefail

# The flow runner supplies a disposable example agent and a credential-free HOME.
"$NEFOR_FLOW_BIN"
exec bun --no-env-file "$NEFOR_FLOW_DIR/assert-routing.ts"
