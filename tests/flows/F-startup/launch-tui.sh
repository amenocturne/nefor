#!/usr/bin/env bash
set -euo pipefail
cd "$NEFOR_FLOW_WORKSPACE"
# Discover the assigned ID from the only session created by the first launch.
"$NEFOR_FLOW_BIN" run --prompt 'Start the example'
shopt -s nullglob
sessions=("$NEFOR_SESSIONS_DIR"/*.jsonl)
if (( ${#sessions[@]} != 1 )); then
  echo 'Expected one session to resume after the first TUI launch' >&2
  exit 1
fi
id=${sessions[0]##*/}
exec "$NEFOR_FLOW_BIN" run --resume "${id%.jsonl}" --prompt 'Resume the example'
