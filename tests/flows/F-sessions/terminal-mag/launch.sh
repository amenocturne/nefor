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
  print "local observe, observe_message = dofile(os.getenv(\"NEFOR_FLOW_DIR\") .. \"/observe.lua\")"
  print "local render = view"
  print "local reduce = update; update = function(msg, ...) observe_message(msg); return reduce(msg, ...) end"
  print "view = function(state, ...) observe(state); return render(state, ...) end"
} { print }' "$chat" > "$chat.new"
mv "$chat.new" "$chat"

launch() {
  local work=$1; shift
  mkdir -p "$work"/{home,sessions,cache,config}
  # The broker classifies commands only with the attested da from a prepared data root.
  mkdir -p "$work/data/packages/da/tag-v0%2e3%2e0/bin"
  cp -L "$NEFOR_FLOW_DA_LINK" "$work/data/packages/da/tag-v0%2e3%2e0/bin/da"
  : > "$work/data/packages/prepared.lock"
  (cd "$work"; HOME="$work/home" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" \
    XDG_CACHE_HOME="$work/cache" XDG_STATE_HOME="$work/state" NEFOR_DATA_DIR="$work/data" \
    NEFOR_SESSIONS_DIR="$work/sessions" "$NEFOR_FLOW_BIN" \
    --config "$fixture" run "$@")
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
  .id == $handle[0].run_id and .count == [1, 1] and .nodes == [
    [["workflow-label"], "workflow-label", 0, "done", " (2)"],
    [["workflow-label", "prepare-label"], "prepare-label", 1, "done", " (2)"],
    [["workflow-label", "publish-label"], "publish-label", 1, "done", ""]
  ]
' "$workspace/live/terminal-sidebar.json" > /dev/null
NEFOR_WITNESS_RUN=$(jq -er .run_id "$workspace/live/handle.json")
NEFOR_WITNESS_SIBLING=$(jq -rs '[.[] | select(.payload | type == "string") | .payload | fromjson | select(.body | type == "object") | select(.from == "mag" and .body.kind == "mag.run_started" and .body.run_name == "unfinished-witness") | .body.run_id] | unique | if length == 1 then .[0] else error("missing or ambiguous sibling") end' "$workspace/reopened/sessions/$name")
export NEFOR_WITNESS_RUN NEFOR_WITNESS_SIBLING
prefix_lines=$(wc -l < "$workspace/reopened/sessions/$name")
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
[[ ! -e "$workspace/reopened/unexpected-generation" && ! -e "$workspace/reopened/unexpected-sibling" && ! -e "$workspace/reopened/unexpected-private-body" ]]
if [[ ! -s "$workspace/reopened/terminal-sidebar.json" ]]; then
  echo 'Missing terminal-witness row after private JSONL-only reopen' >&2
  exit 1
fi
if ! jq -e --slurpfile expected "$workspace/expected-sidebar.json" '. == $expected[0]' \
  "$workspace/reopened/terminal-sidebar.json" > /dev/null; then
  echo 'Reopened terminal MAG row model differs from live' >&2
  diff -u "$workspace/expected-sidebar.json" "$workspace/reopened/terminal-sidebar.json" >&2 || true
  exit 1
fi

[[ -f "$workspace/reopened/fresh-status-checked" && -f "$workspace/reopened/terminal-receipt-observed" ]]
tail -n "+$((prefix_lines + 1))" "$workspace/reopened/sessions/$name" | jq -es \
  --arg run "$NEFOR_WITNESS_RUN" --arg sibling "$NEFOR_WITNESS_SIBLING" '
  map(select(.payload | type == "string") | .payload | fromjson | select(.body | type == "object")) as $events |
  [$events[] | select(.body.kind == "lead-workflow.tool.invoke") | .body.name] == ["mag-status", "mag-status"] and
  all($events[]; . as $event | .body.kind as $kind |
    if ($kind | type) != "string" then true else
      (if ($kind | startswith("mag.")) then .body.run_id != $run and .body.run_id != $sibling else true end) and
      ($kind != "mag.execute" or .from != "lead-workflow") and
      ($kind != "chat.steer" and $kind != "mag.resume_actor" and $kind != "mag.deferred_reply") and
      # Executor instruction discovery asks Actions for the Git root at startup; not a resumed effect.
      ($kind != "action.request" or .body.operation == "git_worktree_root") and
      ($kind | endswith(".capability.invoke") | not) and
      .body.input_cause != "internal_async_completion" and (if (.body.message | type) == "object" then .body.message.input_cause != "internal_async_completion" else true end)
    end)
' > /dev/null
