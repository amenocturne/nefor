#!/bin/sh
# macOS release-mode composition fixture, not an installer or public route.
# Pass the absolute release test executable, matching Cargo target directory,
# and local da 0.3.0 binary. Optional fourth argument: tui (uses tui-driver)
# or generation (use the release engine entry instead of the Rust fixture).
set -eu
test "$#" -eq 3 || { test "$#" -eq 4 && { test "$4" = tui || test "$4" = generation; }; }
mode=${4:-fixture}
fixture=$1
build=$2
classifier=$3
root=$(cd "$(dirname "$0")/../../.." && pwd -P)
mkdir -p "$root/tmp"
stage=$(mktemp -d "$root/tmp/owned-example-agent.XXXXXX")
trap 'rm -rf "$stage"' EXIT
revision=$(git -C "$root" rev-parse --verify HEAD)
prefix="$stage/prefix"
example="$prefix/share/nefor/examples/nefor-agent"
engine="$prefix/bin/nefor"
mkdir -p "$prefix/bin" "$prefix/share/nefor/plugins" "$prefix/share/nefor/examples"
cp "$build/release/nefor" "$engine"
for bin in mock-plugin mag-plugin basic-tools git-worktree tool-gate; do
    cp "$build/release/$bin" "$prefix/share/nefor/plugins/$bin"
if [ "${4:-}" = tui ]; then
    cp "$build/release/nefor-tui" "$prefix/share/nefor/plugins/"
fi
done
git -C "$root" archive "$revision" examples/nefor-agent | tar -xf - -C "$prefix/share/nefor"
"$root/tools/stamp-example-packages.sh" "$example/config/packages.lua" "$revision"
"$root/tools/stamp-example-packages.sh" --check "$example/config/packages.lua" "$engine"
test "$("$classifier" --version)" = 'da 0.3.0'
cat > "$stage/no-ip.sb" <<'SANDBOX'
(version 1)
(allow default)
(deny network*)
(allow network* (local unix-socket))
(allow network* (remote unix-socket))
SANDBOX
prepare_data() {
    dir="$stage/$1"
    mkdir -p "$dir/data/packages/da/tag-v0%2e3%2e0/bin" "$dir/home" "$dir/cwd" "$dir/config" "$dir/cache"
    cp "$classifier" "$dir/data/packages/da/tag-v0%2e3%2e0/bin/da"
    loader="$dir/data/package-loader/commit-$revision"
    runtime="$dir/data/packages/nefor/commit-$revision"
    mkdir -p "$loader" "$runtime"
    git -C "$root" archive "$revision" package-loader/load.lua | tar -xf - -C "$loader"
    git -C "$root" archive "$revision" lua mag plugins | tar -xf - -C "$runtime"
}
run() (
    side=$1 format=$2 prompt=$3 expected=$4
    shift 4
    prepare_data "$side"
    cd "$dir/cwd"
    rc=0
    /usr/bin/sandbox-exec -f "$stage/no-ip.sb" env -i HOME="$dir/home" PATH=/usr/bin:/bin \
        XDG_CONFIG_HOME="$dir/config" XDG_DATA_HOME="$dir/data" XDG_CACHE_HOME="$dir/cache" \
        NEFOR_DATA_DIR="$dir/data" \
        GIT_ALLOW_PROTOCOL=file NEFOR_PRIVATE_EXECUTOR_REPORT="$dir/ambient-report" \
        "$@" --frontend cli --format "$format" --prompt "$prompt" \
        >"$dir/stdout" 2>"$dir/stderr" || rc=$?
    test ! -e "$dir/ambient-report"
    test "$rc" -eq "$expected" || {
        printf '%s: expected exit %s, got %s\n' "$side" "$expected" "$rc" >&2
        cat "$dir/stdout" "$dir/stderr" >&2
        exit 1
    }
)
if [ "${4:-}" = tui ]; then
    . "$root/executor/tests/owned_lua_executor/example_agent_tui.sh"
    exit
fi
for format in text json; do
    if [ "$mode" = generation ]; then
        report="$stage/report-$format"
        run "detached-$format" "$format" 'translate hello to japanese' 0 \
            "$engine" --private-generation-v1 "$revision" "$example" "$stage/detached-$format/data" -- 0>"$report"
        test "$(wc -l < "$report")" -eq 1
        jq -e '. == {selected_status: 0, host_finished: true, wait: {exit: 0}, drain: "completed", persistence: "not_requested", settlement: "no_outstanding"}' "$report" >/dev/null
    else
        run "detached-$format" "$format" 'translate hello to japanese' 0 "$fixture" example-agent "$example/init.lua" "$engine"
    fi
    run "embedded-$format" "$format" 'translate hello to japanese' 0 \
        "$engine" --config "$example" run
    for side in detached embedded; do
        dir="$stage/$side-$format"
        session=$(sed -n 's/^session_id: \([[:alnum:]_-][[:alnum:]_-]*\)$/\1/p' "$dir/stderr")
        test -n "$session"
        printf 'session_id: %s\n' "$session" > "$dir/expected-stderr"
        cmp "$dir/stderr" "$dir/expected-stderr"
        test "$(wc -l < "$dir/stdout")" -eq 1
        grep -q 'こんにちは' "$dir/stdout"
        if [ "$format" = json ]; then
            jq -cSe --arg session "$session" '
                select(.status == "success" and .session_id == $session and
                  (.request_id | type == "string" and length > 0))
                | .session_id = "SESSION" | .request_id = "REQUEST"
            ' "$dir/stdout" > "$dir/answer"
        else
            cp "$dir/stdout" "$dir/answer"
        fi
    done
    cmp "$stage/detached-$format/answer" "$stage/embedded-$format/answer"
done
printf '%s\n' 'ok: commit-pinned example agent release-mode text/JSON stdout, session stderr and exit 0 agree'
