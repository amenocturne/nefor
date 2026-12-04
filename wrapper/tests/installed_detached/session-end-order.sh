#!/usr/bin/env bash
# Diagnostic witness for the missing close on an installed split generation.
set -euo pipefail
if [[ $# != 6 ]]; then
    echo "usage: $0 REV HOME XDG_CONFIG_HOME DATA PUBLIC_LAUNCHER NEW_ARTIFACT_DIR (absolute paths)" >&2
    exit 2
fi
rev=$1 home=$2 config=$3 data=$4 launcher=$5 area=$6
for path in "$home" "$config" "$data" "$launcher" "$area"; do [[ $path = /* ]]; done
[[ $(uname -sm) == 'Darwin arm64' ]]
source "$(dirname "$0")/witness-lib.sh"
mkdir "$area"
bin=$home/.local/share/nefor/bin
witness_signed_install "$launcher" "$bin" "$data" "$rev" nefor-private-source/split-v2 | tee "$area/install-proof"
scratch=$(mktemp -d /private/tmp/nefor-se.XXXXXX)
cleanup() {
    local status=$?
    trap - EXIT INT TERM HUP
    witness_driver_cleanup "$status" || status=$?
    rmdir "$scratch/cwd" || status=1
    if ! rmdir "$scratch" 2>/dev/null; then
        mv "$scratch" "$area/retained-tmp" || status=1
    fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP
mkdir "$scratch/cwd" "$area/cache"
! git -C "$scratch" rev-parse --git-dir >/dev/null 2>&1 || exit 1
profile='(version 1) (allow default) (deny network*) (allow network* (local unix-socket)) (allow network* (remote unix-socket))'
clean=(/usr/bin/sandbox-exec -p "$profile" /usr/bin/env -i HOME="$home" PATH=/usr/bin:/bin
    TERM=xterm-256color TMPDIR="$scratch" XDG_CONFIG_HOME="$config" NEFOR_DATA_DIR="$data"
    XDG_CACHE_HOME="$area/cache" GIT_ALLOW_PROTOCOL=file NEFOR_DEFAULT_PROVIDER=mock-plugin
    NEFOR_DEFAULT_MODEL=mock-model NEFOR_ENABLE_CHATGPT=0 NEFOR_ENABLE_OLLAMA=0 NEFOR_ENABLE_OPENROUTER=0
    NEFOR_TEST_FAST_MOCK=1 NEFOR_SESSIONS_DIR="$area/sessions" NEFOR_LOG_FILE="$area/nefor.log"
    RUST_LOG=info,nefor::ncp::broker=debug)
(cd "$scratch/cwd"; "${clean[@]}" "$launcher" --version) | tee "$area/version"
grep -Fq "commit-g$rev" "$area/version"
witness_driver_start "$scratch/control" "$area/pty" "$scratch/cwd" "${clean[@]}" "$launcher"
roles() {
    ps -wwaxo pid=,ppid=,command= | awk -v bin="$bin" '
        $3 == bin "/nefor-private-broker" {b=$1; bn++}
        $3 == bin "/nefor-private-executor" {e=$1; p=$2; en++}
        $3 == bin "/nefor-tui" && $4 == "--private-channel" {t=$1; tn++}
        END {if (bn != 1 || en != 1 || tn != 1 || p != b) exit 1; print b, e, t}'
}
turn() {
    local name=$1
    witness_ui paste "the secret key is $name" >&2
    witness_ui key Enter >&2
    witness_ui wait --text "secret key is now" --timeout 15000 >&2
    local journal
    for _ in {1..100}; do
        for journal in "$area/sessions/"*.jsonl; do
            if jq -se --arg text "the secret key is $name" '
                [ .[] | select(.payload? != null) | (.payload | fromjson).body ] as $rows
                | [ $rows[] | select(.kind == "chat.input.submit" and .text == $text) | .submission_id ] as $ids
                | ($ids | length) == 1 and any($rows[];
                    .kind == "agentic_loop.request_completed" and .request_id == $ids[0] and
                    .status == "success" and (.answer | contains("secret key is now")))' "$journal" >/dev/null 2>&1; then
                printf '%s\n' "$journal"
                return 0
            fi
        done
        sleep .05
    done
    return 1
}
witness_ui wait --text mock-model --timeout 15000
roles > "$area/old.roles"
old=$(turn shutdown-order-old)
witness_ui paste /new
witness_ui key Enter
for _ in {1..100}; do
    if roles > "$area/new.roles" && ! cmp -s "$area/old.roles" "$area/new.roles"; then break; fi
    sleep .05
done
awk 'NR==1 {b=$1; e=$2; t=$3} NR==2 {ok=($1!=b && $2!=e && $3==t)} END {exit !(NR == 2 && ok)}' \
    "$area/old.roles" "$area/new.roles"
witness_ui wait --text mock-model --timeout 15000
new=$(turn shutdown-order-new)
[[ $new != "$old" ]]
witness_ui paste /quit
witness_ui key Enter
witness_driver_finish

# Observe journal facts and process outcome separately. A targeted flush request
# is intentionally not a journal row; the frontend itself checks its exact ID.
for journal in "$old" "$new"; do
    jq -sce --arg id "$(basename "$journal" .jsonl)" '
        def message: .payload | fromjson;
        def controls($kind): [.[] | select(.origin == "step" and .target == null and .payload != null)
            | select((message | .type == "event" and .from == "sessions" and
                       .body.kind == $kind and .body.session_id == $id))];
        select(.[0]._session == true and .[0].session_id == $id)
        | controls("sessions.session_start") as $start
        | controls("sessions.flush_done") as $flush
        | controls("sessions.session_end") as $end
        | select(($start | length) == 1 and ($flush | length) == 1 and ($end | length) == 0)
        | $flush[0] as $row | ($row | message | .body) as $reply
        | select($reply.error == null and ($reply.request_id | type == "string" and length > 0) and
            ($reply.producer_id | type == "string" and length > 0) and
            ($start[0] | message | .body.producer_id) == $reply.producer_id)
        | {$id, flush_ts:$row.ts, request_id:$reply.request_id, producer_id:$reply.producer_id, end_rows:0}
    ' "$journal"
done | tee "$area/journal-controls.jsonl"
# The handler exception must follow shutdown acceptance in each generation,
# and must originate in the Sessions callback, not an unrelated late send.
awk '
    /owned Lua shutdown accepted/ {if (stage != 0) exit 1; stage=1; print; next}
    /engine shutdown requested code=0 reason=(Session handoff|Terminal closed)/ {
        if (stage != 1 || (n == 0 && !/Session handoff/) || (n == 1 && !/Terminal closed/)) exit 1;
        stage=2; print; next
    }
    /append not submitted: the executor connection is closed/ {if (stage != 2) exit 1; stage=3; print; next}
    /libs\/sessions\/init.lua:.*in field .*handle_shutdown/ {if (stage != 3) exit 1; n++; stage=0; print}
    END {if (n != 2 || stage != 0) exit 1}
' "$area/nefor.log" | tee "$area/shutdown-order"
