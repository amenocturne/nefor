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
# Use the same local preferences and additional-provider list as a user.
cat > "$fixture/config/local.lua" <<'LUA'
return {
  reasoning_effort = assert(os.getenv('FIXTURE_EFFORT')),
  provider = os.getenv('FIXTURE_REOPEN') and 'effortless' or nil,
  extra_providers = {
    { kind = 'mock', name = 'effortless', mock_script = assert(os.getenv('NEFOR_FLOW_DIR')) .. '/effortless.lua' },
  },
}
LUA

launch() {
  local work=$1 boot_model=$2 effort=$3; shift 3
  mkdir -p "$work"/{home,sessions}
  # The broker classifies commands only with the attested da from a prepared data root.
  mkdir -p "$work/data/packages/da/tag-v0%2e3%2e0/bin"
  cp -L "$NEFOR_FLOW_DA_LINK" "$work/data/packages/da/tag-v0%2e3%2e0/bin/da"
  : > "$work/data/packages/prepared.lock"
  (cd "$work"; HOME="$work/home" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" \
    XDG_CACHE_HOME="$work/cache" XDG_STATE_HOME="$work/state" NEFOR_DATA_DIR="$work/data" \
    FIXTURE_EFFORT="$effort" NEFOR_DEFAULT_MODEL="$boot_model" NEFOR_SESSIONS_DIR="$work/sessions" \
    "$NEFOR_FLOW_BIN" --config "$fixture" run "$@")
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
