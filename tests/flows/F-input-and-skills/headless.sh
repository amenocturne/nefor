#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_PROVIDER"
source "$NEFOR_FLOW_DIR/setup.sh"
"$NEFOR_FLOW_BIN" run --frontend cli --mode yolo --format json --prompt 'Check project skill announcements' > "$NEFOR_FLOW_DATA/skills.json"
answer_contains() {
  jq -e --arg text "$1" '.answer | contains($text)' "$NEFOR_FLOW_DATA/skills.json"
}
flow_assert F-input-and-skills-21 answer_contains 'Initial skills startup-probe and global-probe'
flow_assert F-input-and-skills-23 answer_contains 'Lead first project-a notice alpha-probe'
flow_assert F-input-and-skills-24 answer_contains 'Lead repeat project-a notice still present exactly once'
flow_assert F-input-and-skills-25 answer_contains 'Worker own project-a notice alpha-probe'
flow_assert F-input-and-skills-26 answer_contains 'Lead first project-b notice beta-probe'
flow_assert F-input-and-skills-27 answer_contains 'Launch project notice absent'
flow_assert F-input-and-skills-29 answer_contains 'Old instruction notices absent'
