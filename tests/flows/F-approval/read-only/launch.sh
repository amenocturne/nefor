#!/usr/bin/env bash
set -euo pipefail
ln -sf "$NEFOR_FLOW_DIR/classifier.sh" "$NEFOR_FLOW_DA_LINK"
"$NEFOR_FLOW_BIN" run --frontend tui --mode safe
# Assert direct filesystem evidence for the blocked rows as well as the tool result.
for mode in safe auto yolo; do
  for verdict in uncertain denied; do
    marker="readonly-$mode-$verdict.txt"
    if [[ -e $marker ]]; then
      printf 'F-approval-07: refused workflow wrote %s\n' "$marker" >&2
      exit 1
    fi
  done
done
