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

# One prompt produces one live lead completion, even after replay.
flow_turn() {
    jq -es '
      map(select(.type == "turn_finished"))
      | select(length == 1) | .[0]
      | select(.request_id | strings | length > 0)
    ' "$1"
}

flow_answer() {
    local file=${!#}
    flow_turn "$file" | jq -e 'select(.status == "success")' | jq -e "${@:1:$#-1}"
}

flow_session() {
    jq -ers 'map(select(.type == "ready")) | select(length == 1)
      | .[0].session_id | strings | select(length > 0)' "$1"
}

# Let the lead call mag-await. A workflow that outlasts mag-apply's
# synchronous window (3 seconds) answers with an acknowledgment and delivers
# its result later; a mock provider that needs the result waits for it with
# mag-await, so a slow machine takes the same path as a fast one.
flow_lead_may_await() {
    local manifest="$NEFOR_CONFIG_DIR/mag/lib/nefor/toolsets.json"
    jq 'if (.lead.tools | index("mag-await")) then . else .lead.tools += ["mag-await"] end' \
        "$manifest" > "$manifest.fixture"
    mv "$manifest.fixture" "$manifest"
}
