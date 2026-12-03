#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
fixture="$NEFOR_FLOW_WORKSPACE/automatic-compaction-fixture"
mkdir -p "$fixture"
for section in init provider; do
  jq -nr --arg root "$NEFOR_DEV_DIR" --arg bin "$(dirname "$NEFOR_FLOW_BIN")" --arg dir "$fixture" --arg section "$section" '
    "ROOT=" + ($root|@json) + "\nBIN=" + ($bin|@json) + "\nDIR=" + ($dir|@json) +
    "\nCASE=\"authored-cancel\"\ndofile(ROOT.." + (("/engine/tests/compaction_process/" + $section + ".lua")|@json) + ")"
  ' > "$fixture/$section.lua"
done
cp "$NEFOR_DEV_DIR/examples/nefor-agent/agentic-loop/lead.mag" "$fixture/program.mag"
flow_assert F-busy-and-cancel-25 "$NEFOR_FLOW_BIN" --config "$fixture" --data-dir "$fixture"
flow_assert F-busy-and-cancel-25 jq -e '
  .cancelled_request as $id |
  [.events[] | select(.kind == "conversation.fact.recorded") | .event] as $facts |
  ($id | type == "string") and
  any($facts[]; .kind == "context_compaction_requested" and .trigger == "hard" and .request_id == $id) and
  any($facts[]; .kind == "context_compaction_failed" and .request_id == $id) and
  all($facts[]; .kind != "context_compaction_committed" or .request_id != $id) and
  [$facts[] | select(.kind == "turn_interrupted") | .turn_id] == ["held-turn"] and
  any($facts[]; .kind == "turn_completed" and .turn_id == "fresh-turn") and
  all($facts[]; .kind != "turn_failed")
' "$fixture/result.json"
flow_assert F-busy-and-cancel-25 jq -es '
  [.[] | select(.kind == "cancel")] | length == 1
' "$fixture/native.jsonl"
flow_assert F-busy-and-cancel-25 jq -es '
  [.[] | select(.kind == "request")] | length == 2
' "$fixture/native.jsonl"
