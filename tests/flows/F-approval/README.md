# Workflow approval

The Default agent's decision table uses harmless scripts that write and print
an `amber` marker. Both frontends use the same deterministic classifier
fixture: it returns allowed, uncertain, or denied for the named probes and
fails closed on unexpected commands. The headless rows check CLI output and
whether each marker was written. The TUI covers safe/uncertain because only
it can display the permission popup and accept an approval or refusal.

The headless failure probe separately checks that a classifier error does not
run the workflow even in yolo. The TUI also exercises live mode and session
switches.

The permission popup waits allow 20 seconds for a cold workflow compile on
the debug build.

`just check-flows F-approval/read-only` runs only F-approval-07/08. The mock
lead applies a MAG graph containing a ReadOnly worker, which uses its own
`mag-apply` tool to submit a one-node workflow. Only this scenario's staged
classifier is replaced: it checks the ReadOnly flags and assigns stable
verdicts to nine harmless marker commands. The original TUI uses real `da`.

Each safe, auto and yolo row checks the worker's actual result and whether
its unique marker was written. The TUI waits for explicit refusals without
sending any approval or dismissal keys, then checks that no permission
popup is visible. An ask would leave the worker waiting instead of returning
the refusal. This cannot be tested by a headless refusal alone.
