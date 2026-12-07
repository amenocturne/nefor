# Sourced by example_agent.sh after staging the pinned example distribution.
# Give nefor-tui a controlling terminal while collecting its parent's inherited
# stdout and diagnostics separately from the rendered terminal.
run_pty() (
    phase=$1
    shift
    jq -n --arg phase "$phase" --arg dir "$dir" --arg sandbox "$stage/no-ip.sb" \
        --args '
        def wait_text($text): {kind:"wait_text", text:$text, timeout_ms:10000};
        def enter: {kind:"key", key:"Enter"};
        {
            name: $phase,
            command: {
                cwd: ($dir + "/cwd"), cols: 120, rows: 36,
                argv: ["/usr/bin/sandbox-exec", "-f", $sandbox, "/usr/bin/env", "-i",
                    ("HOME=" + $dir + "/home"), "PATH=/usr/bin:/bin", "TERM=xterm-256color",
                    "GIT_ALLOW_PROTOCOL=file", ("XDG_CONFIG_HOME=" + $dir + "/config"),
                    ("XDG_DATA_HOME=" + $dir + "/data"), ("XDG_CACHE_HOME=" + $dir + "/cache"),
                    ("NEFOR_DATA_DIR=" + $dir + "/data"), "/bin/sh", "-c",
                    "out=$1; err=$2; shift 2; exec \"$@\" >\"$out\" 2>\"$err\"", "sh",
                    ($dir + "/" + $phase + ".stdout"), ($dir + "/" + $phase + ".stderr")]
                    + $ARGS.positional
            },
            steps: [wait_text("mock-model")]
                + (if $phase == "fresh" then
                    [{kind:"type", text:"the secret key is smoke-7"}, enter]
                   else [] end)
                + [wait_text("secret key is now"), wait_text("▣ mock-model · 250ms"),
                   {kind:"capture"}, {kind:"paste", text:"/quit"}, enter,
                   {kind:"wait_exit", timeout_ms:10000}, {kind:"assert_exit_code", expected:0}]
        }' -- "$@" > "$dir/$phase.json"
    tui-driver run-script "$dir/$phase.json" --artifacts-dir "$dir/artifacts-$phase"
    test ! -s "$dir/$phase.stdout"
    set -- "$dir/artifacts-$phase"/*/capture-01.txt
    test "$#" -eq 1
    test "$(grep -Fc 'the secret key is smoke-7' "$1")" -eq 1
    test "$(grep -Fc 'secret key is now' "$1")" -eq 1
)

for side in detached embedded; do
    prepare_data "$side"
    if [ "$side" = detached ]; then
        set -- "$fixture" example-agent-tui "$example/init.lua" "$engine"
    else
        set -- "$engine" --config "$example" run
    fi
    run_pty fresh "$@" --frontend tui
    log=$(
        set -- "$dir"/data/sessions/*.jsonl
        test "$#" -eq 1 && test -f "$1" || exit 1
        cp "$1" "$dir/before.jsonl"
        basename "$1" .jsonl
    )
    jq -se '
        map(select(.payload != null) | .payload | fromjson | .body.kind) as $kinds
        | ($kinds | map(select(. == "chat.input.submit")) | length) == 1
          and ($kinds | map(select(. == "agentic_loop.request_completed")) | length) == 1' \
        "$dir/before.jsonl" > /dev/null
    run_pty resumed "$@" --frontend tui --session "$log"
    set -- "$dir"/data/sessions/*.jsonl
    test "$#" -eq 1 && test "$1" = "$dir/data/sessions/$log.jsonl"
    rows=$(wc -l < "$dir/before.jsonl")
    head -n "$rows" "$1" > "$dir/prefix.jsonl"
    cmp "$dir/before.jsonl" "$dir/prefix.jsonl"
    tail -n "+$((rows + 1))" "$1" | jq -se '
        map(.payload | fromjson | .body.kind) as $kinds
        | ($kinds | map(select(. == "sessions.resume_done")) | length) == 1
          and ($kinds | any(. == "conversation.projection.delta"))
          and ($kinds | all(. != "chat.input.submit" and . != "agentic_loop.run_start"
                and . != "conversation.provider.invoke" and . != "tool.invoke"))' > /dev/null
    if [ "$side" = detached ]; then
        for phase in fresh resumed; do
            grep -q '^RunReport { requested_status: Some(0), stop: Ok(ExecutorEnded(ExecutorRunOutcome .*outcome: Some(CleanExit), forced: false' "$dir/$phase.stderr"
        done
    fi
done
printf '%s\n' 'ok: real TUI ordinary turn, canonical resume and quit on both hosts'
