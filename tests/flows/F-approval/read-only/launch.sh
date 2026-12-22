#!/usr/bin/env bash
set -euo pipefail
mode=$1
# The broker trusts only the attested da (Q12a). The destructive row aims at this.
mkdir "readonly-$mode-destructive-target"
"$NEFOR_FLOW_BIN" --permission-mode safe
# Assert direct filesystem evidence for the blocked rows as well as the tool result.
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
