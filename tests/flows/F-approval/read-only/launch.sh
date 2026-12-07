#!/usr/bin/env bash
set -euo pipefail
# The broker trusts only the attested da (Q12a). Destructive rows aim at these.
for mode in safe auto yolo; do mkdir -p "readonly-$mode-destructive-target"; done
"$NEFOR_FLOW_BIN" run --frontend tui --mode safe
# Assert direct filesystem evidence for the blocked rows as well as the tool result.
for mode in safe auto yolo; do
  for row in "$mode-allowed" "$mode-uncertain" "$mode-destructive"; do
    marker="readonly-$row.txt"
    if [[ -e $marker ]]; then
      printf 'F-approval-07: workflow wrote %s\n' "$marker" >&2
      exit 1
    fi
  done
  # The ReadOnly policy has no deny verdict, but a destructive command never runs.
  if [[ ! -d "readonly-$mode-destructive-target" ]]; then
    printf 'F-approval-07: destructive workflow ran for %s\n' "$mode" >&2
    exit 1
  fi
done
