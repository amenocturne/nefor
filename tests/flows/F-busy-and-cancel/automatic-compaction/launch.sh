#!/usr/bin/env bash
set -euo pipefail
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_DIR/provider.lua"
export NEFOR_DEFAULT_MODEL=gpt-test
# Opt the disposable example agent into native compaction (the mock provider's
# translator is swapped by example-fixture.lua). Keep its actual input, lead
# graph, presentation, and cancellation path unchanged.
settings="$NEFOR_CONFIG_DIR/config/settings.lua"
awk '/compaction_policy = \{ kind = "Disabled" \}/ {
  sub(/kind = "Disabled"/, "soft_percent = 60, step_percent = 10, hard_percent = 90"); n++
} {print} END {if(n!=1) exit 1}' "$settings" > "$settings.fixture"
mv "$settings.fixture" "$settings"
exec "$NEFOR_FLOW_BIN" --permission-mode yolo
