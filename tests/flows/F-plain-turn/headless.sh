#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"

printf 'ARCTIC POSTCARD\n' > postcard.txt
flow_assert F-plain-turn-06 "$NEFOR_FLOW_BIN" exec --one-shot --json --screen --permission-mode yolo \
  'Read the postcard' > answer.json
flow_assert F-plain-turn-06 flow_answer '.answer == "Final answer: ARCTIC POSTCARD."' answer.json
flow_assert F-plain-turn-06 jq -es '
  any(.[]; .kind == "view" and (.root | type == "object")) and
  all(.[]; (has("from") and has("body")) | not)
' answer.json
