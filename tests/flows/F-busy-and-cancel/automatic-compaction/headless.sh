#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
fixture="$NEFOR_FLOW_WORKSPACE/automatic-compaction-fixture"
mkdir -p "$fixture"
for section in init provider; do
  jq -nr --arg root "$NEFOR_DEV_DIR" --arg bin "$(dirname "$NEFOR_FLOW_BIN")" --arg dir "$fixture" --arg section "$section" '
    "ROOT=" + ($root|@json) + "\nBIN=" + ($bin|@json) + "\nDIR=" + ($dir|@json) +
    "\nCASE=\"authored-cancel\"\ndofile(ROOT.." + (("/engine/tests/compaction_process/" + $section + ".lua")|@json) + ")"
  ' > "$fixture/$section.lua"
done
cp "$NEFOR_DEV_DIR/examples/nefor-agent/agentic-loop/lead.mag" "$fixture/program.mag"
# Inspect only the fixture's published answer; protocol assertions live in
# the real-process integration test. The native mock gives that answer only
# when the new checkpoint includes the exact fresh authored prompt.
flow_assert F-busy-and-cancel-25 "$NEFOR_FLOW_BIN" --config "$fixture" --data-dir "$fixture" > "$fixture/answer.txt"
flow_assert F-busy-and-cancel-25 grep -Fx 'Fresh answer after hard-compaction cancellation' "$fixture/answer.txt"
