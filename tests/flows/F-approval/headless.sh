#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_PROVIDER"
# Replace only this frontend's staged classifier, before the first launch.
ln -sf "$NEFOR_FLOW_DIR/classifier.sh" "$NEFOR_FLOW_DA_LINK"

run_review() {
  local mode=$1 probe=$2
  "$NEFOR_FLOW_BIN" run --frontend cli --mode "$mode" --format json \
    --prompt "Review workflow $probe" > "$NEFOR_FLOW_DATA/$probe.json"
}

# Safe/uncertain is covered by the TUI popup (F-approval-02); the CLI
# automatically refuses permission requests, so it cannot assert that cell.
while read -r mode assessment outcome id; do
  probe="$mode-$assessment"
  marker="$NEFOR_FLOW_WORKSPACE/approval-$probe.txt"
  response="$NEFOR_FLOW_DATA/$probe.json"
  printf '  Default / %s / %s: expect %s\n' "$mode" "$assessment" "$outcome" >&2
  test ! -e "$marker"
  run_review "$mode" "$probe"
  case $outcome in
    run)
      flow_assert "$id" jq -e '.answer | rtrimstr("\n") == "Workflow wrote: amber"' "$response"
      flow_assert "$id" cmp "$marker" <(printf 'amber\n')
      ;;
    refuse)
      reason="forbidden by the command classifier"
      if [[ $assessment == uncertain ]]; then
        reason="auto mode refuses uncertain calls"
        flow_assert "$id" jq -e '.answer | contains("not shown to be safe")' "$response"
      fi
      flow_assert "$id" jq -e --arg reason "$reason" '.answer | startswith("Workflow review returned: [tool error]") and contains($reason)' "$response"
      flow_assert "$id" test ! -e "$marker"
      ;;
  esac
done <<'TABLE'
safe allowed   run    F-approval-01
auto allowed   run    F-approval-01
yolo allowed   run    F-approval-01
auto uncertain refuse F-approval-03
yolo uncertain run    F-approval-04
safe denied    refuse F-approval-05
auto denied    refuse F-approval-05
yolo denied    run    F-approval-06
TABLE

install -m 755 "$NEFOR_FLOW_DIR/failing-da.sh" "$NEFOR_FLOW_WORKSPACE/failing-da"
ln -sf "$NEFOR_FLOW_WORKSPACE/failing-da" "$NEFOR_FLOW_DA_LINK"
run_review yolo failure
flow_assert F-approval-16 jq -e '.answer | contains("command could not be classified") and contains("approval fixture classifier failure")' "$NEFOR_FLOW_DATA/failure.json"
flow_assert F-approval-16 test ! -e "$NEFOR_FLOW_WORKSPACE/approval-failure.txt"
