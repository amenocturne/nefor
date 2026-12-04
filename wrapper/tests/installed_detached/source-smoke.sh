#!/usr/bin/env bash
# Opt-in control on a disposable, already installed source layout.
set -euo pipefail
if [[ $# != 7 ]]; then
    echo "usage: $0 REV SCHEMA HOME XDG_CONFIG_HOME DATA PUBLIC_LAUNCHER NEW_ARTIFACT_DIR (absolute paths)" >&2
    exit 2
fi
rev=$1 schema=$2 home=$3 config=$4 data=$5 launcher=$6 area=$7
for path in "$home" "$config" "$data" "$launcher" "$area"; do [[ $path = /* ]]; done
[[ $(uname -sm) == 'Darwin arm64' ]]
source "$(dirname "$0")/witness-lib.sh"
mkdir "$area"
mkdir "$area/cwd" "$area/cache"
bin=$home/.local/share/nefor/bin
witness_signed_install "$launcher" "$bin" "$data" "$rev" "$schema" | tee "$area/install-proof"
sockets=$(mktemp -d /tmp/nefor-sw.XXXXXX)
cleanup() {
    local status=$?
    trap - EXIT INT TERM HUP
    witness_driver_cleanup "$status" || status=$?
    rmdir "$sockets" || { test "$status" != 0 || status=1; }
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP
! git -C "$sockets" rev-parse --git-dir >/dev/null 2>&1 || exit 1
profile='(version 1) (allow default) (deny network*) (allow network* (local unix-socket)) (allow network* (remote unix-socket))'
clean=(/usr/bin/sandbox-exec -p "$profile" /usr/bin/env -i HOME="$home" PATH=/usr/bin:/bin
    TERM=xterm-256color TMPDIR="$sockets" XDG_CONFIG_HOME="$config" NEFOR_DATA_DIR="$data"
    XDG_CACHE_HOME="$area/cache" GIT_ALLOW_PROTOCOL=file NEFOR_DEFAULT_PROVIDER=mock-plugin
    NEFOR_DEFAULT_MODEL=mock-model NEFOR_ENABLE_CHATGPT=0 NEFOR_ENABLE_OLLAMA=0 NEFOR_ENABLE_OPENROUTER=0
    NEFOR_TEST_FAST_MOCK=1)
cd "$area/cwd"
"${clean[@]}" "$launcher" --version > "$area/launcher.version"
"${clean[@]}" "$bin/nefor-engine" --version > "$area/direct.version"
cmp "$area/launcher.version" "$area/direct.version"
grep -F "commit-g$rev" "$area/launcher.version"
printf '%s\n' "Got it. The secret key is now in this chat's history." > "$area/expected.out"
for route in launcher direct; do
    entry=$launcher
    if [[ $route == direct ]]; then entry=$bin/nefor-engine; fi
    "${clean[@]}" /usr/bin/env NEFOR_SESSIONS_DIR="$area/$route.sessions" "$entry" \
        run --frontend cli --prompt 'the secret key is installed-source-control' > "$area/$route.out" 2> "$area/$route.err"
    witness_cli_session "$area/$route.err" "$area/$route.sessions"
    cmp "$area/expected.out" "$area/$route.out"
done
cmp "$area/launcher.out" "$area/direct.out"
witness_driver_start "$sockets/control" "$area/pty" "$area/cwd" "${clean[@]}" \
    /usr/bin/env NEFOR_SESSIONS_DIR="$area/pty.sessions" NEFOR_LOG_FILE="$area/pty.nefor.log" "$launcher"
witness_ui wait --text mock-model --timeout 15000
ps -wwaxo pid=,ppid=,command= | awk -v dir="$bin/" 'index($3, dir) == 1' > "$area/processes"
awk -v cmd="$bin/nefor-tui" '$3 == cmd && $4 == "--private-channel" {n++} END {exit n != 1}' "$area/processes"
if [[ $schema == nefor-private-source/argv-v1 ]]; then
    awk -v bin="$bin" '$3 == bin "/nefor-engine" {engine++} $3 ~ /\/nefor-private-(broker|executor)$/ {split_role++} END {exit engine != 1 || split_role != 0}' "$area/processes"
else
    awk -v bin="$bin" '$3 == bin "/nefor-private-broker" {broker=$1; bn++} $3 == bin "/nefor-private-executor" {parent=$2; en++} END {exit !(bn == 1 && en == 1 && parent == broker)}' "$area/processes"
fi
witness_ui paste 'the secret key is installed-source-pty'
witness_ui key Enter
witness_ui wait --text 'secret key is now' --timeout 15000
completed() (
    shopt -s nullglob
    set -- "$area/pty.sessions/"*.jsonl
    test "$#" -eq 1 || exit 1
    jq -se '[.[] | select(.payload != null) | .payload | fromjson | .body |
        select(.kind == "agentic_loop.request_completed" and .status == "success" and
               (.answer | contains("secret key is now")))] | length == 1' "$1" >/dev/null
)
for _ in {1..100}; do
    if completed; then break; fi
    sleep .05
done
completed
witness_ui paste /quit
witness_ui key Enter
witness_driver_finish
# Do not hide a shutdown lifecycle diagnostic behind the child exit status.
if grep -F 'append not submitted: the executor connection is closed' "$area/pty.nefor.log"; then
    echo 'Installed app exited zero but attempted an ordinary append after shutdown acceptance' >&2
    exit 1
fi
test -s "$area/pty.nefor.log"
