#!/usr/bin/env bash
set -euo pipefail
"$NEFOR_FLOW_BIN" run --mode yolo
# Exit alone is not evidence that the stop preserved the lead. Correlate
# the two command deliveries with the conversation manager's recorded facts.
# The canonical log now includes /quit teardown: a killed host result after
# sessions.session_end is not evidence that stopping a turn killed the host.
jq -es '
  [ .[] | select(.payload) | .payload | fromjson ] as $events |
  [$events | to_entries[] | select(.value.from == "sessions"
    and .value.body.kind == "sessions.session_end") | .key] as $ends |
  if ($ends | length) != 1 then error("expected one session end after quit") else . end |
  [ $events[] | select(.from == "mag") | .body |
    select(.kind == "mag.run_started" and .principal == "lead") | .run_id ] as $hosts |
  ($hosts | length) == 1 and ($hosts[0] != null) and (
    [$events[:$ends[0]][] | .body | select(.run_id == $hosts[0])] as $live |
    [$live[] | select(.kind == "mag.host.input") | .packet.value] as $commands |
    ($commands | map(.value.turn_id)) as $ids |
    ($commands | map(.constructor)) == ["Begin", "Cancel", "Begin"] and
    $ids[0] != null and $ids[0] == $ids[1] and $ids[2] != null and $ids[0] != $ids[2] and
    [$events[:$ends[0]][] | select(.from == "conversation-manager" and .body.kind == "conversation.fact.recorded") |
      .body.event | select(.run_id == $hosts[0] and (.kind | IN("turn_completed", "turn_failed", "turn_interrupted"))) |
      [.turn_id, .kind]] == [[$ids[0], "turn_interrupted"], [$ids[2], "turn_completed"]] and
    all($live[]; .kind != "mag.run_result") and
    all($events[$ends[0]:][] | .body | select(.run_id == $hosts[0]);
      .kind != "mag.host.input" and (.kind != "mag.run_result" or .status == "killed"))
  )' "$NEFOR_SESSIONS_DIR"/*.jsonl
