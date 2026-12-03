#!/usr/bin/env bash
set -euo pipefail

# The flow runner supplies a disposable example agent and a credential-free HOME.
mv "$NEFOR_CONFIG_DIR/init.lua" "$NEFOR_CONFIG_DIR/example_agent.lua"
cat "$NEFOR_FLOW_DIR/tap.lua" > "$NEFOR_CONFIG_DIR/init.lua"
printf '\ndofile(NEFOR_CONFIG_DIR .. "/example_agent.lua")\n' >> "$NEFOR_CONFIG_DIR/init.lua"
"$NEFOR_FLOW_BIN" run
exec bun --no-env-file "$NEFOR_FLOW_DIR/assert-routing.ts"
