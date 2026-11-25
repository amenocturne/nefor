# Workflow approval

The original TUI cases use the prepared real `da`. They cover the
safe/uncertain permission popup, including approval and refusal, and exercise
live mode and session switches.

The Default decision-table matrix runs headless with a deterministic
classifier fixture: it returns allowed, uncertain, or denied for the named
`amber` marker scripts and fails closed on unexpected commands. The rows
check CLI output and whether each marker was written. The separate ReadOnly
TUI matrix also uses a fixture, as described below.

The existing headless failure probe uses a failing classifier fixture to
check that a classifier error does not run the workflow even in yolo.

The permission popup waits allow 20 seconds for a cold workflow compile on
the debug build.

`just check-flows F-approval/read-only` runs only F-approval-07/08. The mock
lead applies a MAG graph containing a ReadOnly worker, which uses its own
`mag-apply` tool to submit a one-node workflow. The ReadOnly classifier
fixture checks the policy flags and assigns stable verdicts to nine harmless
marker commands.

Each safe, auto and yolo row checks the worker's actual result and whether
its unique marker was written. The TUI waits for explicit refusals without
sending any approval or dismissal keys, then checks that no permission
popup is visible. An ask would leave the worker waiting instead of returning
the refusal. This cannot be tested by a headless refusal alone.
