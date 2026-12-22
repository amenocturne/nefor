#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_PROVIDER"
flow_lead_may_await
# The broker trusts only the attested da (Q12a); the provider picks commands
# that da allows, defers or denies.

# Nefor reads standard input; without /dev/null it would take the remaining cells.
run_review() {
  local mode=$1 probe=$2
  "$NEFOR_FLOW_BIN" exec --one-shot --json --permission-mode "$mode" \
    "Review workflow $probe" < /dev/null > "$NEFOR_FLOW_DATA/$probe.json"
}

# Safe needs a person, so all three safe assessments run in the TUI.
cells=$(cat <<'TABLE'
auto allowed   run    F-approval-01
yolo allowed   run    F-approval-01
auto uncertain refuse F-approval-03
yolo uncertain run    F-approval-04
auto denied    refuse F-approval-05
yolo denied    run    F-approval-06
TABLE
)
ran=0
while read -r mode assessment outcome id; do
  probe="$mode-$assessment"
  marker="$NEFOR_FLOW_WORKSPACE/approval-$probe.txt"
  response="$NEFOR_FLOW_DATA/$probe.json"
  printf '  Default / %s / %s: expect %s\n' "$mode" "$assessment" "$outcome" >&2
  test ! -e "$marker"
  run_review "$mode" "$probe"
  case $outcome in
    run)
      flow_assert "$id" flow_answer '.answer | rtrimstr("\n") == "Workflow wrote: amber"' "$response"
      # Only the uncertain command writes its marker.
      if [[ $assessment == uncertain ]]; then
        flow_assert "$id" cmp "$marker" <(printf 'amber\n')
      fi
      ;;
    refuse)
      reason="forbidden by the command classifier"
      if [[ $assessment == uncertain ]]; then
        reason="auto mode refuses uncertain calls"
        flow_assert "$id" flow_answer '.answer | contains("not shown to be safe")' "$response"
      fi
      flow_assert "$id" flow_answer --arg reason "$reason" '.answer | startswith("Workflow review returned: [tool error]") and contains($reason)' "$response"
      flow_assert "$id" test ! -e "$marker"
      ;;
  esac
  ran=$((ran + 1))
done <<< "$cells"
cells_count=$(wc -l <<< "$cells")
if ((ran != cells_count)); then
  printf 'F-approval: ran %d of %d cells\n' "$ran" "$cells_count" >&2
  exit 1
fi

# F-approval-16 (an unavailable classifier) needs a classifier that fails on
# demand, which the attested-da trust path rules out; it is not run here.
