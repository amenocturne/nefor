nefor exec --one-shot --json --permission-mode yolo 'Check unavailable writing tool' > tools.json
answers tools.json 'contains("unknown tool `write_file`")'
answers tools.json 'capture("available tools: (?<names>[^\n]+)").names | split(", ") | sort ==
  (["read_file", "read_image", "discover_instruction_files", "skill", "mag-status", "mag-terminate",
    "mag-write-file", "mag-inspect", "mag-preview", "mag-apply"] | sort)'
[[ ! -e must-not-exist.txt ]]

# The results come back in the order of the calls, not in the order in which the tools end. Only here
# the lead has a tool for that.
cp "$NEFOR_FLOW_DIR/order-tools.lua" "$NEFOR_CONFIG_DIR/tools.lua"
toolsets="$NEFOR_CONFIG_DIR/mag/lib/nefor/toolsets.json"
jq '.lead.tools += ["order_probe"]' "$toolsets" > toolsets.json
mv toolsets.json "$toolsets"
nefor exec --one-shot --json --permission-mode yolo 'Check tool result order' > order.json
[[ $(tail -1 order-settled.txt) == violet ]]
answers order.json 'fromjson == [
  {id: "call_order_z", content: "violet order payload"},
  {id: "call_order_a", content: "[tool error] copper order payload"},
  {id: "call_order_m", content: "amber order payload"}
]'
