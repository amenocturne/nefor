#!/bin/sh
# Run with already built release artifacts; never installs or fetches anything.
set -eu
if [ "$#" -ne 2 ]; then
    echo "usage: $0 RELEASE_TARGET_DIR EXACT_ENGINE_REVISION" >&2
    exit 2
fi
release=$(cd "$1" && pwd -P)
revision=$2
root=$(cd "$(dirname "$0")/../../.." && pwd -P)
jq=$(command -v jq)
mkdir -p "$root/tmp"
for case in ${FIXTURE_ONLY:-handoff loss plugin-exit}; do
    area=$(mktemp -d "$root/tmp/installed-detached-$case.XXXXXX")
    mkdir -p "$area/home" "$area/data"
    socket_root=$(mktemp -d /tmp/nefor-matched.XXXXXX)
    trap 'rmdir "$socket_root"' EXIT
    if git -C "$socket_root" rev-parse --is-inside-work-tree >/dev/null 2>&1; then exit 1; fi
    /usr/bin/sandbox-exec -p '(version 1) (allow default) (deny network*) (allow network* (local unix-socket)) (allow network* (remote unix-socket))' \
        env -i HOME="$area/home" PATH=/usr/bin:/bin TMPDIR="$socket_root" \
        FIXTURE_CASE="$case" FIXTURE_ENGINE="$release/nefor" FIXTURE_CONNECTOR="$release/nefor-connector" \
        FIXTURE_BROKER="$release/nefor-private-broker" FIXTURE_EXECUTOR="$release/nefor-lua-executor" \
        FIXTURE_DATA="$area/data" FIXTURE_REVISION="$revision" FIXTURE_JQ="$jq" \
        NEFOR_LOG_FILE="$area/custom.log" \
        NEFOR_PRIVATE_EXECUTOR_REPORT="$area/data/ambient-report" NEFOR_PRIVATE_SESSION_REQUEST_ID=ambient \
        "$release/nefor-test-watchdog" --phase "$case" --timeout-seconds 25 --artifact-root "$area/watchdog" -- \
        "$release/examples/installed-detached-supervisor-fixture" 2>"$area/stderr" || {
            cat "$area/stderr" >&2
            exit 1
        }
    if [ "$case" = plugin-exit ]; then
        awk -v expected="nefor: plugin 'fixture-crash' exited abnormally (exit_code); see $area/custom.log for details" '
            $0 == "fixture terminal exited its display loop" { closed = NR }
            $0 == expected { notice = NR; count++ }
            END { exit !(closed && notice > closed && count == 1) }
        ' "$area/stderr" || { cat "$area/stderr" >&2; exit 1; }
    fi
    rmdir "$socket_root"
    trap - EXIT
done
