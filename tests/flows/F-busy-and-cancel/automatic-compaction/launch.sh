#!/usr/bin/env bash
set -euo pipefail
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_DIR/provider.lua"
export NEFOR_DEFAULT_MODEL=gpt-test
# Opt the disposable example agent into native compaction. Keep its actual input,
# lead graph, presentation, and cancellation path unchanged.
init="$NEFOR_CONFIG_DIR/init.lua"
awk '
  /if p.kind == "mock" then/ {mock=1}
  mock && /translator = require\("openai-provider"\).translator,/ && !replaced {
    sub(/openai-provider/, "chatgpt-provider"); replaced++
    print; print "        tool_gate = tool_settings.gate,"; next
  }
  {print}
  END {if(replaced!=1) exit 1}' "$init" > "$init.fixture"
mv "$init.fixture" "$init"
profile="$NEFOR_CONFIG_DIR/model-profiles/init.lua"
awk '/compaction_policy = \{ kind = "Disabled" \},/ {
  sub(/kind = "Disabled"/, "soft_percent = 60, step_percent = 10, hard_percent = 90"); n++
} {print} END {if(n!=1) exit 1}' "$profile" > "$profile.fixture"
mv "$profile.fixture" "$profile"
exec "$NEFOR_FLOW_BIN" run --mode yolo
