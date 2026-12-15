#!/usr/bin/env bash
set -euo pipefail
"$NEFOR_FLOW_BIN" --permission-mode yolo
# Exit alone is not evidence that the stop preserved the lead. Correlate
# the two command deliveries with the conversation manager's recorded facts.
# /quit teardown kills the host: MAG answers "killed" when its stdin closes,
# and that reply is recorded during the shutdown drain, before Sessions writes
# its own session_end last. So the host's only result must be that teardown
# kill, after the second turn completed, with no command after it.
jq -es '
  [ .[] | select(.payload) | .payload | fromjson ] as $events |
  [$events | to_entries[] | select(.value.from == "sessions"
    and .value.body.kind == "sessions.session_end") | .key] as $ends |
  if ($ends | length) != 1 or $ends[0] != ($events | length) - 1
  then error("expected one session end, last, after quit") else . end |
  [ $events[] | select(.from == "mag") | .body |
    select(.kind == "mag.run_started" and .principal == "lead") | .run_id ] as $hosts |
  ($hosts | length) == 1 and ($hosts[0] != null) and (
    [$events | to_entries[] | select(.value.body.kind == "mag.run_result"
      and .value.body.run_id == $hosts[0]) | .key] as $results |
    ($results | length) == 1 and $events[$results[0]].body.status == "killed" and (
    [$events[:$results[0]][] | .body | select(.run_id == $hosts[0])] as $live |
    [$live[] | select(.kind == "mag.host.input") | .packet.value] as $commands |
    ($commands | map(.value.turn_id)) as $ids |
    ($commands | map(.constructor)) == ["Begin", "Cancel", "Begin"] and
    $ids[0] != null and $ids[0] == $ids[1] and $ids[2] != null and $ids[0] != $ids[2] and
    [$events[:$results[0]][] | select(.from == "conversation-manager" and .body.kind == "conversation.fact.recorded") |
      .body.event | select(.run_id == $hosts[0] and (.kind | IN("turn_completed", "turn_failed", "turn_interrupted"))) |
      [.turn_id, .kind]] == [[$ids[0], "turn_interrupted"], [$ids[2], "turn_completed"]] and
    all($events[$results[0]:][] | .body | select(.run_id == $hosts[0]); .kind != "mag.host.input"))
  )' "$NEFOR_SESSIONS_DIR"/*.jsonl
