# Source from headless.sh; each assertion must use its numbered flow-spec ID.
flow_assert() {
    local id=${1:-} flow=${NEFOR_FLOW_ID%%/*} status
    if [[ $# -lt 2 || $id != "$flow"-[0-9][0-9] ]]; then
        printf 'invalid\n' >> "$NEFOR_FLOW_ASSERTION_LOG"
        printf 'flow_assert: expected %s-NN followed by a command (got %q)\n' "$flow" "$id" >&2
        return 2
    fi
    shift
    if "$@"; then
        printf 'pass %s\n' "$id" >> "$NEFOR_FLOW_ASSERTION_LOG"
        printf '  pass %s (headless)\n' "$id" >&2
    else
        status=$?
        printf 'fail %s\n' "$id" >> "$NEFOR_FLOW_ASSERTION_LOG"
        printf '  fail %s (headless, exit %s)\n' "$id" "$status" >&2
        return "$status"
    fi
}
