#!/usr/bin/env bash
set -euo pipefail

# Use the real native supervisor, connector and TUI. A disposable config
# adds only a read-only observation to the actual terminal view.
fixture=$NEFOR_CONFIG_DIR
workspace=$NEFOR_FLOW_WORKSPACE
tty_path=$(tty)
local_tmp=$(mktemp -d /tmp/nefor-file.XXXXXX)
trap 'rm -rf "$local_tmp"' EXIT
export TMPDIR=$local_tmp NEFOR_RUNTIME_ROOT=$NEFOR_DEV_DIR
export NEFOR_MOCK_PROVIDER_SCRIPT=$NEFOR_FLOW_DIR/provider.lua
python3 - "$fixture/chat/init.lua" <<'PY'
from pathlib import Path
import sys
p=Path(sys.argv[1]);s=p.read_text();q='tui.start {\n';assert s.count(q)==1
s=s.replace(q,'''local observe = dofile(os.getenv("NEFOR_FLOW_DIR") .. "/observe.lua")
local render = view
view = function(state, ...)
  observe(state)
  return render(state, ...)
end
''' + q);p.write_text(s)
PY

launch() {
  local work=$1 boot_model=$2; shift 2
  mkdir -p "$work"/{home,data/bin,sessions,cache,config}
  ln -s "$NEFOR_FLOW_BIN" "$work/data/bin/nefor-engine"
  ln -s "$CARGO_TARGET_DIR/debug/nefor-tui" "$work/data/bin/nefor-tui"
  (cd "$work"; HOME="$work/home" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" \
    XDG_CACHE_HOME="$work/cache" XDG_STATE_HOME="$work/state" NEFOR_DATA_DIR="$work/data" \
    NEFOR_DEFAULT_MODEL="$boot_model" NEFOR_SESSIONS_DIR="$work/sessions" "$CARGO_TARGET_DIR/debug/nefor-wrapper" \
    "$work/data" "$fixture" "$fixture/chat/init.lua" -- "$@")
}
launch "$workspace/live" file-origin-model
shopt -s nullglob
sessions=("$workspace/live/sessions"/*.jsonl)
[[ ${#sessions[@]} == 1 ]]
name=${sessions[0]##*/}
mkdir -p "$workspace/reopened/sessions"
cp "${sessions[0]}" "$workspace/reopened/sessions/$name"
cp "$workspace/live/frontend-state.json" "$local_tmp/before.json"
[[ $(cat "$workspace/live/provider-requests") == generate ]]
rm -rf "$workspace/live"
[[ ! -e "$workspace/live" ]]

printf '\033[2J\033[HIndependent private reopen boundary\n'
ready=0
for ((i=0; i<200; i++)); do
  read -r rows cols < <(stty size < "$tty_path")
  if [[ $cols == 151 ]]; then ready=1; break; fi
  sleep 0.05
done
[[ $ready == 1 ]]
launch "$workspace/reopened" boot-default-model --resume "${name%.jsonl}"
[[ ! -e "$workspace/reopened/provider-requests" ]]
jq -e --slurpfile before "$local_tmp/before.json" '
  . == $before[0] and .model == "file-origin-model" and
  ([.entries[].role] == ["user", "assistant"]) and
  ([.entries[].text] == ["Original portable question", "Private file-only answer"])
' "$workspace/reopened/frontend-state.json"
