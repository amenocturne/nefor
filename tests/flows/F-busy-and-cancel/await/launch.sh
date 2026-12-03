#!/usr/bin/env bash
set -euo pipefail
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_DIR/provider.lua"
cat "$NEFOR_FLOW_DIR/cancel-hook.lua" >> "$NEFOR_CONFIG_DIR/init.lua"
manifest="$NEFOR_CONFIG_DIR/mag/lib/nefor/toolsets.json"
jq '.lead.tools += ["mag-await"]' "$manifest" > "$manifest.fixture"
mv "$manifest.fixture" "$manifest"
"$NEFOR_FLOW_BIN" run --mode yolo
[[ -f await-child-ready && -f await-child-release && -f await-child-finished ]]
[[ $(cat await-provider-calls.txt) == $'user:Start and await the held child\ntool:mag-apply\nuser:Fresh input while child is still held\nuser:await-child-nudge' ]]
jq -es '
  [ .[] | select(.payload) | .payload | fromjson | objects | .body | objects ] as $wire |
  [ $wire[] | select(.kind == "mag.host.input") | .packet.value ] as $commands |
  [ $wire[] | select(.kind == "lead-workflow.tool.invoke" and .name == "mag-await") | .id ] as $await |
  [ $wire[] | select(.kind == "conversation.fact.recorded") | .event | objects |
    select(.actor_id == "lead-model" and (.kind | IN("turn_interrupted", "turn_completed", "turn_failed"))) |
    [.turn_id, .kind] ] as $finished |
  ($await|length) == 1 and
  any($wire[]; .kind == "lead-workflow.tool.cancel" and .id == $await[0]) and
  ($commands | map(.constructor)) == ["Begin", "Cancel", "Begin", "Begin"] and
  $commands[0].value.turn_id == $commands[1].value.turn_id and
  $commands[0].value.turn_id != $commands[2].value.turn_id and
  $commands[3].value.turn_id != $commands[0].value.turn_id and
  $commands[3].value.turn_id != $commands[2].value.turn_id and
  $commands[3].value.messages[0].input_cause.value == "internal_async_completion" and
  $finished == [[$commands[0].value.turn_id, "turn_interrupted"],
    [$commands[2].value.turn_id, "turn_completed"], [$commands[3].value.turn_id, "turn_completed"]]
' "$NEFOR_SESSIONS_DIR"/*.jsonl
