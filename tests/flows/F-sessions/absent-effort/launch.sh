#!/usr/bin/env bash
set -euo pipefail

fixture=$NEFOR_CONFIG_DIR
workspace=$NEFOR_FLOW_WORKSPACE
tty_path=$(tty)
# Unix sockets need a short path even when the flow runs in a nested worktree.
TMPDIR=$(mktemp -d /tmp/nefor-effort.XXXXXX)
export TMPDIR
trap 'rm -rf "$TMPDIR"' EXIT

export NEFOR_RUNTIME_ROOT=$NEFOR_DEV_DIR
# Configure two offline provider processes, and observe the actual TUI reducer.
sed '$d' "$fixture/config/init.lua" > "$fixture/config/fixture.lua"
cat >> "$fixture/config/fixture.lua" <<'LUA'
local effort = assert(os.getenv('FIXTURE_EFFORT'))
M.active.default_reasoning_effort = effort
M.active.lead_reasoning_effort = effort
if os.getenv('FIXTURE_REOPEN') then M.active.default_provider = 'effortless' end
return M
LUA
mv "$fixture/config/fixture.lua" "$fixture/config/init.lua"
awk '
  { print }
  /^local provider_settings = configured_providers[(]cfg[.]enabled_providers[)]$/ {
    n++
    print "provider_settings[#provider_settings + 1] = { kind = \047mock\047, name = \047effortless\047, mock_script = assert(os.getenv(\047NEFOR_FLOW_DIR\047)) .. \047/effortless.lua\047 }"
  }
  END { if (n != 1) exit 1 }
' "$fixture/init.lua" > "$fixture/fixture.lua"
mv "$fixture/fixture.lua" "$fixture/init.lua"

sed '/^tui.start {/i\
update = dofile(os.getenv("NEFOR_FLOW_DIR") .. "/observe.lua")(update)\
' "$fixture/chat/init.lua" > "$fixture/chat/fixture.lua"
mv "$fixture/chat/fixture.lua" "$fixture/chat/init.lua"

launch() {
  local work=$1 boot_model=$2 effort=$3; shift 3
  mkdir -p "$work"/{home,data/bin,sessions}
  ln -s "$NEFOR_FLOW_BIN" "$work/data/bin/nefor-engine"
  ln -s "$CARGO_TARGET_DIR/debug/nefor-tui" "$work/data/bin/nefor-tui"
  (cd "$work"; HOME="$work/home" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" \
    XDG_CACHE_HOME="$work/cache" XDG_STATE_HOME="$work/state" NEFOR_DATA_DIR="$work/data" \
    FIXTURE_EFFORT="$effort" NEFOR_DEFAULT_MODEL="$boot_model" NEFOR_SESSIONS_DIR="$work/sessions" \
    "$CARGO_TARGET_DIR/debug/nefor-wrapper" "$work/data" "$fixture" "$fixture/chat/init.lua" -- "$@")
}
launch "$workspace/live" prior-model low
set -- "$workspace/live/sessions/"*.jsonl
[[ $# == 1 && -f $1 ]]
name=${1##*/}
mkdir -p "$workspace/reopened/sessions"
cp "$1" "$workspace/reopened/sessions/$name"
jq -es '[.[] | select(.origin == "step" and .target == null) | (.payload | fromjson).body | select(.kind == "conversation.fact.recorded") | .event | select(.kind == "turn_started") | .provenance]
  | map([.provider, .model, .reasoning_effort]) ==
    [["mock-plugin", "prior-model", "low"], ["effortless", "effortless-model", null]]' "$1"
jq -es '. == [{provider:"mock-plugin", model:"prior-model", reasoning_effort:"low"},
  {provider:"effortless", model:"effortless-model"}]' "$workspace/live/requests.jsonl"
rm -rf "$workspace/live"

printf '\033[2J\033[HReopen generation from session file\n'
ready=0
for ((i=0; i<200; i++)); do
  read -r rows cols < <(stty size < "$tty_path")
  if [[ $cols == 151 ]]; then ready=1; break; fi
  sleep 0.05
done
[[ $ready == 1 ]]
FIXTURE_REOPEN=1 launch "$workspace/reopened" effortless-model high --resume "${name%.jsonl}"
jq -ens --slurpfile tui "$workspace/reopened/restored-selection.jsonl" \
  --slurpfile requests "$workspace/reopened/requests.jsonl" '
  {provider:"effortless", model:"effortless-model"} as $expected
  | if $tui == [$expected + {before_effort:"high", before_provider:$expected.provider, before_model:$expected.model}]
      and $requests == [$expected]
    then true else error({tui:$tui, requests:$requests} | tostring) end'
