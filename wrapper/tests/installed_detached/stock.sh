#!/bin/sh
# Manual macOS release witness; not an installation or a test of provenance.
set -eu
if [ "$#" -ne 3 ]; then
    echo "usage: $0 RELEASE_DIR EXACT_ENGINE_REVISION DA_0.3.0" >&2
    exit 2
fi
release=$(cd "$1" && pwd -P)
revision=$2
classifier=$3
test "$("$classifier" --version)" = 'da 0.3.0'
root=$(cd "$(dirname "$0")/../../.." && pwd -P)
mkdir -p "$root/tmp"
area=$(mktemp -d "$root/tmp/matched-stock.XXXXXX")
printf 'Stock fixture artifacts: %s\n' "$area"
# Darwin's Unix socket path limit requires a short, non-Git TMPDIR.
sockets=$(mktemp -d /tmp/nefor-stock.XXXXXX)
control=$sockets/control
cleanup() {
    if [ -S "$control" ]; then tui-driver session stop --socket "$control" >/dev/null; fi
    if [ -n "${driver_pid:-}" ]; then wait "$driver_pid" || :; fi
    rmdir "$sockets"
}
trap cleanup EXIT
if git -C "$sockets" rev-parse --is-inside-work-tree >/dev/null 2>&1; then exit 1; fi
prefix=$area/prefix
example=$prefix/share/nefor/examples/nefor-agent
data=$area/data
loader=$data/package-loader/commit-$revision
runtime=$data/packages/nefor/commit-$revision
da=$data/packages/da/tag-v0%2e3%2e0/bin
mkdir -p "$prefix/bin" "$prefix/share/nefor/plugins" "$loader" "$runtime" "$da" \
    "$area/home" "$area/cwd" "$area/config" "$area/cache"
cp "$classifier" "$da/da"
cp "$release/nefor" "$release/nefor-private-broker" "$release/nefor-private-executor" "$prefix/bin/"
for bin in mock-plugin mag-plugin basic-tools git-worktree tool-gate nefor-connector; do
    cp "$release/$bin" "$prefix/share/nefor/plugins/"
done
git -C "$root" archive "$revision" examples/nefor-agent | tar -xf - -C "$prefix/share/nefor"
git -C "$root" archive "$revision" package-loader/load.lua | tar -xf - -C "$loader"
git -C "$root" archive "$revision" lua mag plugins | tar -xf - -C "$runtime"
"$root/tools/stamp-example-packages.sh" "$example/config/packages.lua" "$revision"
"$root/tools/stamp-example-packages.sh" --check "$example/config/packages.lua" "$prefix/bin/nefor"

tui-driver session start --socket "$control" --artifacts-dir "$area/pty" \
    --cols 120 --rows 36 --cwd "$area/cwd" -- \
    /usr/bin/sandbox-exec -p '(version 1) (allow default) (deny network*) (allow network* (local unix-socket)) (allow network* (remote unix-socket))' \
    /usr/bin/env -i HOME="$area/home" PATH=/usr/bin:/bin TERM=xterm-256color TMPDIR="$sockets" \
    XDG_CONFIG_HOME="$area/config" XDG_DATA_HOME="$data" XDG_CACHE_HOME="$area/cache" \
    GIT_ALLOW_PROTOCOL=file FIXTURE_STOCK_CONFIG="$example" FIXTURE_RUNTIME="$runtime" \
    FIXTURE_TUI="$release/nefor-tui" FIXTURE_DATA="$data" FIXTURE_REVISION="$revision" \
    FIXTURE_BROKER="$prefix/bin/nefor-private-broker" FIXTURE_EXECUTOR="$prefix/bin/nefor-private-executor" \
    FIXTURE_ENGINE="$prefix/bin/nefor" \
    "$release/examples/installed-detached-supervisor-fixture" >"$area/driver.log" 2>&1 &
driver_pid=$!
for _ in $(seq 1 50); do
    test ! -S "$control" || break
    kill -0 "$driver_pid"
    sleep 0.1
done
ui() { action=$1; shift; tui-driver session "$action" --socket "$control" "$@"; }
wait_text() { ui wait --text "$1" --timeout 10000; }
submit() { ui "$1" "$2"; ui key Enter; }
pids() { ps -wwaxo pid=,ppid=,command= | awk -v cmd="$1" -v arg="$2" '$3 == cmd && index($0, arg) { print $1 }'; }
wait_text 'mock-model'
submit paste 'the secret key is split-fixture-7'
wait_text 'secret key is now'
wait_text '▣ mock-model · 250ms'
set -- "$data"/sessions/*.jsonl
test "$#" -eq 1 && test -f "$1"
journal=$1
session=$(basename "$journal" .jsonl)
for _ in $(seq 1 50); do
    grep -q 'agentic_loop.request_completed' "$journal" && break
    sleep 0.1
done
grep -q 'agentic_loop.request_completed' "$journal"
broker=$(pids "$prefix/bin/nefor-private-broker" "$data")
executor=$(pids "$prefix/bin/nefor-private-executor" "$data")
tui=$(pids "$release/nefor-tui" "$example/chat/init.lua")
test "$(ps -o ppid= -p "$executor" | tr -d ' ')" = "$broker"
test "$(ps -o ppid= -p "$broker" | tr -d ' ')" = "$(ps -o ppid= -p "$tui" | tr -d ' ')"
channel=$(ps -ww -o command= -p "$executor" | sed -n 's/.* --channel \([^ ]*\).*/\1/p')
test -S "$channel"
generation=$(basename "$(dirname "$channel")")
kill -KILL "$executor"
wait_text 'Lua executor lost (OS signal 9).'
cp "$journal" "$area/before.jsonl"
submit type 'blocked prompt'
submit paste "/resume $session"
ui wait --idle 500 --timeout 5000
wait_text 'Lua executor lost (OS signal 9).'
test -z "$(pids "$prefix/bin/nefor-private-broker" "$data")"
test -z "$(pids "$prefix/bin/nefor-private-executor" "$data")"
test "$tui" = "$(pids "$release/nefor-tui" "$example/chat/init.lua")"
cmp "$area/before.jsonl" "$journal"
submit type "/resume $session"
wait_text 'secret key is now'
test "$tui" = "$(pids "$release/nefor-tui" "$example/chat/init.lua")"
test -n "$(pids "$prefix/bin/nefor-private-executor" "$data")"
submit paste '/quit'
ui wait --exit --timeout 10000 > "$area/exit.json"
jq -e '.ok and .exit_code == 0' "$area/exit.json" >/dev/null
set -- "$data"/sessions/*.jsonl
test "$#" -eq 1 && test "$1" = "$journal"
rows=$(wc -l < "$area/before.jsonl" | tr -d ' ')
head -n "$rows" "$journal" > "$area/prefix.jsonl"
cmp "$area/before.jsonl" "$area/prefix.jsonl"
tail -n "+$((rows + 1))" "$journal" > "$area/resumed.jsonl"
jq -se --arg session "$session" --arg request "executor-recovery-$generation" '
    map(select(.payload != null) | .payload | fromjson | .body) as $bodies
    | ($bodies | map(select(.kind == "sessions.session_start")) | length == 1 and
        .[0].session_id == $session and .[0].request_id == $request and .[0].from_resume == true)
      and ($bodies | map(select(.kind == "sessions.resume_done")) | length == 1 and
        .[0].session_id == $session and .[0].request_id == $request and .[0].resume_id != null)
      and ($bodies | all(.kind != "chat.input.submit" and .kind != "agentic_loop.run_start"
        and .kind != "conversation.provider.invoke" and .kind != "tool.invoke"))
' "$area/resumed.jsonl" >/dev/null
printf '%s\n' 'ok: same stock TUI, no automatic replacement, explicit correlated resume on unchanged journal prefix, no work replay'
