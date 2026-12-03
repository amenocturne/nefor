#!/usr/bin/env bash
set -euo pipefail
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_DIR/provider.lua"
cat "$NEFOR_FLOW_DIR/cancel-hook.lua" >> "$NEFOR_CONFIG_DIR/init.lua"
"$NEFOR_FLOW_BIN" run --mode safe
[[ ! -e approval-cancel-must-stay-absent ]]
[[ $(cat approval-provider-calls.txt) == $'user:Stop pending approval\nuser:Fresh input after approval cancellation' ]]
jq -es '
  [ .[] | select(.payload) | .payload | fromjson | objects | .body | objects ] as $wire |
  [ $wire[] | select(.kind == "chat.tool.popup_request" and .tool == "mag-apply") | .id ] as $asked |
  [ $wire[] | select(.kind == "mag.host.input") | .packet.value ] as $commands |
  [ $wire[] | select(.kind == "conversation.fact.recorded") | .event | objects |
    select(.actor_id == "lead-model" and (.kind | IN("turn_interrupted", "turn_completed", "turn_failed"))) |
    [.turn_id, .kind] ] as $finished |
  ($asked|length) == 1 and
  any($wire[]; .kind == "chat.tool.permission_closed" and .id == $asked[0]) and
  any($wire[]; .kind == "tool.permission_response" and .id == $asked[0]) and
  ($commands | map(.constructor)) == ["Begin", "Cancel", "Begin"] and
  $commands[0].value.turn_id == $commands[1].value.turn_id and
  $commands[0].value.turn_id != $commands[2].value.turn_id and
  $finished == [[$commands[0].value.turn_id, "turn_interrupted"], [$commands[2].value.turn_id, "turn_completed"]]
' "$NEFOR_SESSIONS_DIR"/*.jsonl
