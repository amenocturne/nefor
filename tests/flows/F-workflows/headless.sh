#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_PROVIDER"
source "$NEFOR_FLOW_DIR/setup.sh"
for prompt in 'what is my cwd' 'list files'; do
  flow_assert F-workflows-02 "$NEFOR_FLOW_BIN" exec --one-shot --json --permission-mode yolo \
    "$prompt" > "$NEFOR_FLOW_DATA/workflow.json"
  case "$prompt" in
    'what is my cwd')
      flow_assert F-workflows-10 flow_answer --arg answer "Working directory: $(pwd -P)" \
        '.answer | sub("\\n+$"; "") == $answer' "$NEFOR_FLOW_DATA/workflow.json" ;;
    'list files')
      flow_assert F-workflows-10 flow_answer '.answer | startswith("Files in cwd: ") and contains("flow-directory-probe.txt")' \
        "$NEFOR_FLOW_DATA/workflow.json" ;;
  esac
done
