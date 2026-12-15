#!/usr/bin/env bash
set -euo pipefail
export NEFOR_BUSY_TTY=$(tty)
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_DIR/provider.lua"
export NEFOR_COLD_FLOW_STAGE=old
"$NEFOR_FLOW_BIN" --permission-mode yolo
shopt -s nullglob
sessions=("$NEFOR_SESSIONS_DIR"/*.jsonl)
[[ ${#sessions[@]} == 1 ]]
session=${sessions[0]##*/}
cp "${sessions[0]}" old-session.jsonl
# Between processes the old screen can still match restored history. Clear
# it and hold this fixture-only marker until the driver acknowledges it via
# resize. It will then wait for the real reopened transcript before typing.
printf '\033[2J\033[HCold reopen fixture boundary\n'
ready=0
for ((i=0; i<200; i++)); do
  read -r rows cols < <(stty size < "$NEFOR_BUSY_TTY")
  if [[ $cols == 181 ]]; then ready=1; break; fi
  sleep 0.05
done
[[ $ready == 1 ]]
export NEFOR_COLD_FLOW_STAGE=reopened
"$NEFOR_FLOW_BIN" --permission-mode yolo resume "${session%.jsonl}"
# Capture every native mock request in the reopened process, not merely the
# response that happened to paint. Only one request, from the new human turn.
[[ $(cat cold-provider-prompts.txt) == 'Human input after cold reopen' ]]
jq -es --slurpfile old old-session.jsonl '
  def wire: [.[] | select(.payload) | .payload | fromjson | objects | select(.body | type == "object")];
  ($old | wire) as $before | (wire) as $all |
  [ $before[] | select(.from == "mag" and .body.kind == "mag.run_started") | .body ] as $oldruns |
  [ $oldruns[] | select(.principal == "lead") | .run_id ] as $oldlead |
  ($all[($before|length):] | map(.body)) as $fresh |
  [ $fresh[] | select(.kind == "mag.run_started") ] as $newruns |
  ($all[:($before|length)] == $before) and
  ($oldlead|length) == 1 and ($oldruns|length) == 2 and
  any($before[] | select(.from == "conversation-manager" and .body.kind == "conversation.fact.recorded") |
    .body.event | objects; .kind == "turn_interrupted" and .run_id == $oldlead[0]) and
  ($newruns|length) == 1 and $newruns[0].principal == "lead" and
  $newruns[0].run_id != $oldlead[0] and
  [ $fresh[] | select(.kind == "mag.host.input" and .packet.value.constructor == "Begin") |
    [.run_id, .packet.value.value.messages[0].content] ] ==
    [[$newruns[0].run_id, "Human input after cold reopen"]]
' "${sessions[0]}"
