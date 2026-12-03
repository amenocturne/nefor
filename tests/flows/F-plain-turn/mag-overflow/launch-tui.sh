#!/usr/bin/env bash
set -euo pipefail
mv "$NEFOR_CONFIG_DIR/init.lua" "$NEFOR_CONFIG_DIR/example_agent.lua"
cat "$NEFOR_FLOW_DIR/tap.lua" > "$NEFOR_CONFIG_DIR/init.lua"
printf '\ndofile(NEFOR_CONFIG_DIR .. "/example_agent.lua")\nobserve_dispatch()\n' >> "$NEFOR_CONFIG_DIR/init.lua"
status=0
"$NEFOR_FLOW_BIN" run || status=$?
# Check the trace independently of how Engine reports the dead child on quit.
[[ $status == 0 || $status == 1 ]]
exec bun --no-env-file "$NEFOR_FLOW_DIR/assert-overflow.ts"
