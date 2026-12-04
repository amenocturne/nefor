#!/usr/bin/env bash
set -euo pipefail

fixture=$NEFOR_CONFIG_DIR
workspace=$NEFOR_FLOW_WORKSPACE
tty_path=$(tty)
# The private Unix-domain socket needs a short directory on macOS.
socket_tmp=$(mktemp -d /tmp/nefor-mag.XXXXXX)
trap 'rm -rf "$socket_tmp"' EXIT
export TMPDIR=$socket_tmp NEFOR_RUNTIME_ROOT=$NEFOR_DEV_DIR

chat=$fixture/chat/init.lua
[[ $(grep -c '^tui.start {$' "$chat") == 1 ]]
awk '/^tui.start \{$/ {
  print "local observe = dofile(os.getenv(\"NEFOR_FLOW_DIR\") .. \"/observe.lua\")"
  print "local render = view"
  print "view = function(state, ...) observe(state); return render(state, ...) end"
} { print }' "$chat" > "$chat.new"
mv "$chat.new" "$chat"

launch() {
  local work=$1; shift
  mkdir -p "$work"/{home,data/bin,sessions,cache,config}
  ln -s "$NEFOR_FLOW_BIN" "$work/data/bin/nefor-engine"
  ln -s "$CARGO_TARGET_DIR/debug/nefor-tui" "$work/data/bin/nefor-tui"
  (cd "$work"; HOME="$work/home" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" \
    XDG_CACHE_HOME="$work/cache" XDG_STATE_HOME="$work/state" NEFOR_DATA_DIR="$work/data" \
    NEFOR_SESSIONS_DIR="$work/sessions" "$CARGO_TARGET_DIR/debug/nefor-wrapper" \
    "$work/data" "$fixture" "$chat" -- "$@")
}

launch "$workspace/live" --mode yolo
shopt -s nullglob
sessions=("$workspace/live/sessions"/*.jsonl)
[[ ${#sessions[@]} == 1 ]]
name=${sessions[0]##*/}
mkdir -p "$workspace/reopened/sessions"
bun "$NEFOR_FLOW_DIR/recorded-prefix.ts" "${sessions[0]}" "$workspace/reopened/sessions/$name"
jq -e --slurpfile handle "$workspace/live/handle.json" '
  .label == "terminal-witness" and .status == "success" and
  .id == $handle[0].run_id and .nodes == [["7:produce", "done"]]
' "$workspace/live/terminal-sidebar.json" > /dev/null
mv "$workspace/live/terminal-sidebar.json" "$workspace/expected-sidebar.json"
rm -rf "$workspace/live"

printf '\033[2J\033[HIndependent terminal MAG reopen\n'
ready=0
for ((i=0; i<200; i++)); do
  read -r rows cols < <(stty size < "$tty_path")
  if [[ $cols == 151 ]]; then ready=1; break; fi
  sleep 0.05
done
[[ $ready == 1 ]]
export NEFOR_FLOW_REOPEN=1
launch "$workspace/reopened" --resume "${name%.jsonl}"
[[ ! -e "$workspace/reopened/unexpected-generation" && ! -e "$workspace/reopened/unexpected-sibling" ]]
if [[ ! -s "$workspace/reopened/terminal-sidebar.json" ]]; then
  echo 'Missing terminal-witness row after private JSONL-only reopen' >&2
  exit 1
fi
jq -e --slurpfile expected "$workspace/expected-sidebar.json" '. == $expected[0]' \
  "$workspace/reopened/terminal-sidebar.json" > /dev/null
