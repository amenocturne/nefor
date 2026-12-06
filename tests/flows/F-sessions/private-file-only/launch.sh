#!/usr/bin/env bash
set -euo pipefail

# Use the real native supervisor, connector and TUI. A disposable config
# instruments the real frontend and redelivers the engine’s own restore event.
fixture=$NEFOR_CONFIG_DIR
workspace=$NEFOR_FLOW_WORKSPACE
tty_path=$(tty)
local_tmp=$(mktemp -d /tmp/nefor-file.XXXXXX)
trap 'rm -rf "$local_tmp"' EXIT
export TMPDIR=$local_tmp NEFOR_RUNTIME_ROOT=$NEFOR_DEV_DIR
export NEFOR_MOCK_PROVIDER_SCRIPT=$NEFOR_FLOW_DIR/provider.lua
python3 - "$fixture/chat/init.lua" "$fixture/init.lua" <<'PY'
from pathlib import Path
import sys
p=Path(sys.argv[1]);s=p.read_text();q='tui.start {\n';assert s.count(q)==1
s=s.replace(q,'''local observe = dofile(os.getenv("NEFOR_FLOW_DIR") .. "/observe.lua")
if os.getenv("NEFOR_FLOW_REOPEN") == "1" then
  update = dofile(os.getenv("NEFOR_FLOW_DIR") .. "/selection-tui.lua")(update)
end
local render = view
view = function(state, ...)
  observe(state)
  return render(state, ...)
end
''' + q);p.write_text(s)
p=Path(sys.argv[2]);s=p.read_text()
q='dispatch = file_route.dispatch(route, dispatch_lifecycle, receipts)'
assert s.count(q)==1
s=s.replace(q,q+'''
if os.getenv("NEFOR_FLOW_REOPEN") == "1" then
  dispatch = dofile(os.getenv("NEFOR_FLOW_DIR") .. "/selection-engine.lua")(dispatch)
end
''');p.write_text(s)
PY

launch() {
  local work=$1 boot_model=$2; shift 2
  mkdir -p "$work"/{home,sessions,cache,config}
  # The broker classifies commands only with the attested da from a prepared data root.
  mkdir -p "$work/data/packages/da/tag-v0%2e3%2e0/bin"
  cp -L "$NEFOR_FLOW_DA_LINK" "$work/data/packages/da/tag-v0%2e3%2e0/bin/da"
  : > "$work/data/packages/prepared.lock"
  (cd "$work"; HOME="$work/home" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" \
    XDG_CACHE_HOME="$work/cache" XDG_STATE_HOME="$work/state" NEFOR_DATA_DIR="$work/data" \
    NEFOR_DEFAULT_MODEL="$boot_model" NEFOR_SESSIONS_DIR="$work/sessions" "$NEFOR_FLOW_BIN" \
    --config "$fixture" run "$@")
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
export NEFOR_FLOW_REOPEN=1
launch "$workspace/reopened" boot-default-model --resume "${name%.jsonl}"
[[ ! -e "$workspace/reopened/provider-requests" ]]
jq -e --slurpfile before "$local_tmp/before.json" '
  . == $before[0] and .model == "file-origin-model" and
  ([.entries[].role] == ["user", "assistant"]) and
  ([.entries[].text] == ["Original portable question", "Private file-only answer"])
' "$workspace/reopened/restored-state.json"

[[ $(cat "$workspace/reopened/native-selection") == explicit-user-model ]]
jq -e --slurpfile before "$local_tmp/before.json" '
  del(.provider, .model, .reasoning_effort) == ($before[0] | del(.provider, .model, .reasoning_effort))
' "$workspace/reopened/frontend-state.json"
jq -es '
  map([.source, .origin, .ack_model]) == [
    ["engine", "session_history", "file-origin-model"],
    ["mock-plugin", null, "explicit-user-model"],
    ["mock-plugin", "session_history", "provider-history-lookalike"],
    ["mock-plugin", "provider_boot", "boot-default-model"],
    ["engine", "session_history", "file-origin-model"]
  ] and all(.[]; .settled) and
  .[0].before_model == "boot-default-model" and
  (.[0].session | type == "string" and length > 0) and
  (.[0].session as $session | all(.[]; .session == $session and (.origin != "session_history" or .ack_session == $session))) and
  (.[0].ack_resume | type == "string" and length > 0) and
  (.[0].ack_resume as $opening | all(.[]; .origin != "session_history" or .ack_resume == $opening)) and
  .[1].pending_model == "explicit-user-model" and .[1].pending_provider == "mock-plugin" and
  .[1].provider == "mock-plugin" and .[1].model == "explicit-user-model" and .[1].effort != "high" and
  .[2].ack_provider == "lookalike-provider" and .[2].ack_effort == "high" and
  .[4].ack_provider == "stale-provider" and .[4].ack_effort == "high" and
  (.[1] as $chosen | all(.[2:][]; [.provider, .model, .effort] == [$chosen.provider, $chosen.model, $chosen.effort]))
' "$workspace/reopened/selection-deliveries.jsonl"

# Confirm the canonical UI request and provider reply, then the engine's
# acceptance via the manager's recorded provenance for this conversation.
jq -es --slurpfile before "$local_tmp/before.json" '
  $before[0] as $prior |
  [ .[] | select(.origin == "step" and .target == null) | (.payload | fromjson)
    | select(
      (.from == "nefor-tui" and .body.kind == "chat.model.set" and .body.provider == "mock-plugin" and .body.model == "explicit-user-model") or
      (.from == "mock-plugin" and .body.kind == "chat.model.set_ack" and .body.provider == "mock-plugin" and .body.model == "explicit-user-model") or
      (.from == "conversation-manager" and .body.kind == "conversation.fact.recorded" and .body.duplicate == false and
        .body.session_id == $prior.session_id and .body.event.conversation_id == $prior.conversation_id and
        .body.event.kind == "provenance_updated" and .body.event.provenance.provider == "mock-plugin" and
        .body.event.provenance.model == "explicit-user-model"))
    | .body.kind ] == ["chat.model.set", "chat.model.set_ack", "conversation.fact.recorded"]
' "$workspace/reopened/sessions/$name"
