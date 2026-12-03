#!/bin/sh
# macOS-only private fixture; no installed/default activation.
# Pass the absolute owned_lua_executor full-test executable, the matching
# Cargo target directory (with all listed debug binaries), and local da 0.3.0.
set -eu
test "$#" -eq 3
fixture=$1
build=$2
classifier=$3
root=$(cd "$(dirname "$0")/../../.." && pwd -P)
mkdir -p "$root/tmp"
stage=$(mktemp -d "$root/tmp/owned-example-agent.XXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/bin/debug"
for bin in nefor mock-plugin mag-plugin basic-tools git-worktree tool-gate; do
    cp "$build/debug/$bin" "$stage/bin/debug/$bin"
done
cat > "$stage/no-ip.sb" <<'SANDBOX'
(version 1)
(allow default)
(deny network*)
(allow network* (local unix-socket))
(allow network* (remote unix-socket))
SANDBOX
prompt='translate hello to japanese'
run() (
    side=$1
    shift
    dir="$stage/$side"
    mkdir -p "$dir/data/packages/da/tag-v0%2e3%2e0/bin" "$dir/home" "$dir/cwd" "$dir/config" "$dir/cache"
    cp "$classifier" "$dir/data/packages/da/tag-v0%2e3%2e0/bin/da"
    cd "$dir/cwd"
    /usr/bin/sandbox-exec -f "$stage/no-ip.sb" env -i HOME="$dir/home" PATH=/usr/bin:/bin \
        XDG_CONFIG_HOME="$dir/config" XDG_DATA_HOME="$dir/data" XDG_CACHE_HOME="$dir/cache" \
        NEFOR_DATA_DIR="$dir/data" NEFOR_DEV_DIR="$root" CARGO_TARGET_DIR="$stage/bin" \
        GIT_ALLOW_PROTOCOL=file "$@" --frontend cli --format json --prompt "$prompt" \
        >"$dir/stdout" 2>"$dir/stderr"
) || { cat "$stage/$1/stderr" >&2; return 1; }
run detached "$fixture" example-agent
run embedded "$stage/bin/debug/nefor" --config "$root/examples/nefor-agent" run
# The child's stdout is intentionally routed to broker diagnostics here. This
# is evidence of Lua output, not a claim about the public CLI stdout contract.
test ! -s "$stage/detached/stdout"
normalize() {
    jq -ce 'select(.status == "success" and (.session_id | length > 0) and (.request_id | length > 0)) | {status, answer}'
}
sed -n 's/^.*nefor::ncp::connection: \({.*}\) plugin=config-lua$/\1/p' "$stage/detached/stderr" | normalize > "$stage/detached/answer"
normalize < "$stage/embedded/stdout" > "$stage/embedded/answer"
cmp "$stage/detached/answer" "$stage/embedded/answer"
grep -q 'こんにちは' "$stage/detached/answer"
printf '%s\n' 'ok: unchanged example agent completed and flushed on both hosts'
