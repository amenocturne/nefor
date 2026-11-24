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

printf '%s\n' 'violet order payload' > "$NEFOR_FLOW_WORKSPACE/order-violet.txt"
printf '%s\n' 'amber order payload' > "$NEFOR_FLOW_WORKSPACE/order-amber.txt"
"$NEFOR_FLOW_BIN" run --frontend cli --mode yolo --format json \
  --prompt 'Check tool result order' > "$NEFOR_FLOW_DATA/tool-order.json"
flow_assert F-tools-02 jq -e '
  .answer | fromjson |
  (map(.id) == ["call_order_z", "call_order_a", "call_order_m"])
  and (.[0].content | contains("violet order payload"))
  and (.[1].content | contains("file not found: order-missing.txt"))
  and (.[2].content | contains("amber order payload"))
' "$NEFOR_FLOW_DATA/tool-order.json"
