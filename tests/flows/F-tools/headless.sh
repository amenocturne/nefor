#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_PROVIDER"
flow_assert F-tools-03 "$NEFOR_FLOW_BIN" run --frontend cli --mode yolo --format json \
  --prompt 'Check unavailable writing tool' > "$NEFOR_FLOW_DATA/tools.json"
flow_assert F-tools-03 jq -e '.answer | contains("unknown tool `write_file`")' "$NEFOR_FLOW_DATA/tools.json"
# Compare membership, not formatting or authored order.
flow_assert F-tools-04 jq -e '.answer | capture("available tools: (?<names>[^\\n]+)").names | split(", ") | sort == (["read_file", "read_image", "discover_instruction_files", "skill", "mag-status", "mag-terminate", "mag-write-file", "mag-preview", "mag-apply"] | sort)' "$NEFOR_FLOW_DATA/tools.json"
flow_assert F-tools-05 test ! -e "$NEFOR_FLOW_WORKSPACE/must-not-exist.txt"
