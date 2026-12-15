#!/usr/bin/env bash
set -euo pipefail
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_DIR/provider.lua"
printf 'OLD_NATIVE_RESULT\n' > old-read.txt
printf 'NEW_NATIVE_RESULT\n' > new-read.txt
"$NEFOR_FLOW_BIN" --permission-mode yolo
[[ $(cat tool-native-order.txt) == $'dispatched:old-read.txt\nwithheld:old-read.txt\ndispatched:new-read.txt\nreleased:old-before-new' ]]
[[ $(cat tool-provider-order.txt) == $'user:Stop the first native read\nuser:Please make a fresh native read\ntool:read_file' ]]
if grep -qF 'OLD_NATIVE_RESULT' "$NEFOR_SESSIONS_DIR"/*.jsonl; then exit 1; fi
jq -es '
  [ .[] | select(.payload) | .payload | fromjson | objects | .body | objects ] as $wire |
  [ $wire[] | select(.kind == "mag.host.input") | .packet.value ] as $commands |
  [ $wire[] | select(.kind == "conversation.fact.recorded") | .event | objects |
    select(.actor_id == "lead-model" and (.kind | IN("turn_interrupted", "turn_completed", "turn_failed"))) |
    [.turn_id, .kind] ] as $finished |
  ($commands | map(.constructor)) == ["Begin", "Cancel", "Begin"] and
  $commands[0].value.turn_id == $commands[1].value.turn_id and
  $commands[0].value.turn_id != $commands[2].value.turn_id and
  $finished == [[$commands[0].value.turn_id, "turn_interrupted"], [$commands[2].value.turn_id, "turn_completed"]]
' "$NEFOR_SESSIONS_DIR"/*.jsonl
