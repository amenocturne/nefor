# No TTY, installation or provider is involved. Keep reading until the
# supervisor closes our stdin so the same frontend survives replacement.
set -eu
printf 'frontend\n' >> "$1/frontend-boots"
while IFS= read -r line; do
    printf '%s\n' "$line" >> "$1/frontend-input"
    case "$line" in
        *'"executor_lost"'*)
            # The Lua-local connector makes the drain unproven in this case.
            # Close the frontend rather than request unsupported recovery.
            if [ "$FIXTURE_CASE" = plugin-exit ]; then break; fi
            printf '%s\n' "$line" | "$2" -ce '
                .executor_lost as $lost
                | select($lost.can_recover and $lost.status == {
                    selected_status: null, host_finished: false, wait: {exit: 29}, drain: "completed", persistence: "not_requested", settlement: "no_outstanding"
                  })
                | {generation: $lost.generation,
                   recover_session: {resume: "saved session", permission_mode: "auto", request_id: "loss-request"}}
            '
            ;;
        *) printf '%s\n' '{"fixture_received":true}' ;;
    esac
done
printf 'fixture terminal exited its display loop\n' >&2
