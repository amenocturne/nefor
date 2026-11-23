#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"

printf 'ARCTIC POSTCARD\n' > postcard.txt
flow_assert F-plain-turn-06 "$NEFOR_FLOW_BIN" run --frontend cli --mode yolo \
  --prompt 'Read the postcard' --format json > answer.json
flow_assert F-plain-turn-06 jq -e -s 'length == 1 and .[0].answer == "Final answer: ARCTIC POSTCARD."' answer.json
