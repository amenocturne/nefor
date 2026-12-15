#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_PROVIDER"
flow_assert F-tools-03 "$NEFOR_FLOW_BIN" exec --one-shot --json --permission-mode yolo \
  'Check unavailable writing tool' > "$NEFOR_FLOW_DATA/tools.json"
flow_assert F-tools-03 flow_answer '.answer | contains("unknown tool `write_file`")' "$NEFOR_FLOW_DATA/tools.json"
# Compare membership, not formatting or authored order.
flow_assert F-tools-04 flow_answer '.answer | capture("available tools: (?<names>[^\\n]+)").names | split(", ") | sort == (["read_file", "read_image", "discover_instruction_files", "skill", "mag-status", "mag-terminate", "mag-write-file", "mag-preview", "mag-apply"] | sort)' "$NEFOR_FLOW_DATA/tools.json"
flow_assert F-tools-05 test ! -e "$NEFOR_FLOW_WORKSPACE/must-not-exist.txt"

# Configure the fixture tool only after the stock unavailable-tool assertions.
cp "$NEFOR_FLOW_DIR/order-tools.lua" "$NEFOR_CONFIG_DIR/read-only-tools/init.lua"
toolsets="$NEFOR_CONFIG_DIR/mag/lib/nefor/toolsets.json"
jq '.lead.tools += ["order_probe"]' "$toolsets" > "$toolsets.fixture"
mv "$toolsets.fixture" "$toolsets"
bun --no-env-file -e '
  const result = Bun.spawnSync(Bun.argv.slice(1), {
    stdout: "inherit", stderr: "inherit", timeout: 25000, killSignal: "SIGKILL",
  });
  if (result.signalCode) console.error("Ordering turn terminated:", result.signalCode);
  process.exit(result.exitCode ?? 1);
' -- "$NEFOR_FLOW_BIN" exec --one-shot --json --permission-mode yolo \
  'Check tool result order' > "$NEFOR_FLOW_DATA/tool-order.json"

assert_completion_order() {
  local -a colors=()
  while IFS= read -r color; do colors+=("$color"); done < order-settled.txt
  printf '  fixture settlement order: %s\n' "${colors[*]}"
  [[ ${colors[*]} == 'copper amber violet' || ${colors[*]} == 'amber copper violet' ]]
}
flow_assert F-tools-02 assert_completion_order

assert_model_order() {
  flow_answer '.answer | fromjson | . == [
    {id: "call_order_z", content: "violet order payload"},
    {id: "call_order_a", content: "[tool error] copper order payload"},
    {id: "call_order_m", content: "amber order payload"}
  ]' "$1"
}
flow_assert F-tools-02 assert_model_order "$NEFOR_FLOW_DATA/tool-order.json"

# Negative control: keep every actual result intact, but put the same results
# in the observed settlement order. The same oracle must reject that answer.
arrival_order="$NEFOR_FLOW_DATA/tool-order-by-settlement.json"
jq --rawfile receipts order-settled.txt '
  select(.type == "turn_finished") | ($receipts | split("\n") | map(select(length > 0))) as $colors
  | (.answer | fromjson | INDEX(.id)) as $results
  | .answer = ($colors | map($results[({violet: "call_order_z", copper: "call_order_a", amber: "call_order_m"})[.]]) | tojson)
' "$NEFOR_FLOW_DATA/tool-order.json" > "$arrival_order"
reject_arrival_order() {
  local status=0
  assert_model_order "$arrival_order" || status=$?
  [[ $status == 1 ]]
}
flow_assert F-tools-02 reject_arrival_order
