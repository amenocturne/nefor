# Source from a single retained Bash process with set -euo pipefail.
# Call witness_driver_finish only after app exit; an EXIT trap should call
# witness_driver_cleanup to capture failures without reporting success.

witness_sha() { shasum -a 256 < "$1" | cut -d ' ' -f1; }

witness_signed_install() (
    local launcher=$1 bin=$2 data=$3 rev=$4 schema=$5
    local descriptor="$2/../.nefor-private-install.json" name digest
    [[ $rev =~ ^[0-9a-f]{40}$ && -L $launcher && -f $descriptor && ! -L $descriptor ]] || exit 1
    [[ "$launcher" -ef "$bin/nefor-launcher" ]] || exit 1
    test "$(git -C "$data/packages/nefor/commit-$rev" rev-parse --verify HEAD)" = "$rev" || exit 1
    jq -e --arg rev "$rev" --arg schema "$schema" '
        .commit == $rev and .schema == $schema and
        (.binaries | length > 0 and all(to_entries[];
            (.key | test("^[A-Za-z0-9-]+$")) and (.value | test("^[a-f0-9]{64}$")))) and
        (if $schema == "nefor-private-source/split-v2" then
            [.binaries["nefor-private-broker", "nefor-private-executor", "nefor-engine",
                       "nefor-tui", "nefor-connector", "nefor-launcher"]] |
            all(. != null) and (unique | length == 6)
        else $schema == "nefor-private-source/argv-v1" end)
    ' "$descriptor" >/dev/null || exit 1
    diff -u <(LC_ALL=C ls -A "$bin" | LC_ALL=C sort) <(jq -r '.binaries | keys[]' "$descriptor" | LC_ALL=C sort) || exit 1
    while IFS=$'\t' read -r name digest; do
        [[ -f $bin/$name && ! -L $bin/$name && -x $bin/$name ]] || exit 1
        /usr/bin/codesign --verify --strict "$bin/$name" || exit 1
        test "$(witness_sha "$bin/$name")" = "$digest" || exit 1
    done < <(jq -r '.binaries | to_entries[] | [.key, .value] | @tsv' "$descriptor")
    printf 'Verified %s %s descriptor sha256=%s\n' "$schema" "$rev" "$(witness_sha "$descriptor")"
)

# Stderr may carry diagnostics as well as exactly one session header.
# Bind the header to the only journal created by this invocation.
witness_cli_session() (
    local stderr=$1 sessions=$2 header session
    header=$(grep '^session_id:' "$stderr") || exit 1
    [[ $header =~ ^session_id:\ ([0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12})$ ]] || exit 1
    session=${BASH_REMATCH[1]}
    shopt -s nullglob dotglob
    set -- "$sessions/"*.jsonl
    [[ $# == 1 && $1 == "$sessions/$session.jsonl" && -f $1 && -s $1 ]] || exit 1
    jq -e --arg id "$session" '._session == true and .session_id == $id' \
        < <(head -n 1 "$1") >/dev/null
)

witness_ui() {
    local action=$1
    shift
    tui-driver session "$action" --socket "$witness_socket" "$@"
}

witness_driver_start() {
    witness_socket=$1 witness_artifacts=$2
    local cwd=$3
    shift 3
    test ! -e "$witness_socket"
    tui-driver session start --socket "$witness_socket" --artifacts-dir "$witness_artifacts" \
        --cols 120 --rows 36 --cwd "$cwd" -- "$@" >"$witness_artifacts.driver.log" 2>&1 &
    witness_driver_pid=$!
    local attempt
    for attempt in {1..200}; do
        test ! -S "$witness_socket" || return 0
        kill -0 "$witness_driver_pid" || break
        sleep .025
    done
    cat "$witness_artifacts.driver.log" >&2
    return 1
}

witness_driver_finish() {
    witness_ui wait --exit --timeout 10000 > "$witness_artifacts.exit.json" || return 1
    jq -e '.ok and .exit_code == 0' "$witness_artifacts.exit.json" >/dev/null || return 1
    witness_driver_close
}

witness_driver_close() {
    local result=0 attempt
    witness_ui artifact --out "$witness_artifacts" || result=1
    witness_ui stop || result=1
    for attempt in {1..100}; do
        kill -0 "$witness_driver_pid" 2>/dev/null || break
        sleep .025
    done
    if kill -0 "$witness_driver_pid" 2>/dev/null; then
        echo "tui-driver service did not exit after stop" >&2
        kill -KILL "$witness_driver_pid" 2>/dev/null || :
        result=1
    fi
    wait "$witness_driver_pid" || result=1
    witness_driver_pid=
    return "$result"
}

witness_driver_cleanup() {
    local result=$1
    if [[ -n ${witness_driver_pid:-} ]]; then
        witness_driver_close || { test "$result" != 0 || result=1; }
    fi
    return "$result"
}
