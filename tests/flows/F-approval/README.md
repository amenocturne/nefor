# Workflow approval

The original TUI cases use the prepared real `da`. They cover the
safe/uncertain permission popup, including approval and refusal, and exercise
live mode and session switches.

Safe allowed and denied commands also run in the TUI. Headless checks
exercise auto and yolo using the attested classifier, checking the answer
and marker files.

The permission popup waits allow 20 seconds for a cold workflow compile on
the debug build.

`just check flows F-approval/read-only F-approval/read-only-auto
F-approval/read-only-yolo` runs only F-approval-07/08, one permission mode per
scenario; each starts in safe mode and switches with a command. The mock
lead applies a MAG graph containing a ReadOnly worker, which uses its own
`mag-apply` tool to submit a one-node workflow. The ReadOnly classifier
fixture checks the policy flags and assigns stable verdicts to nine harmless
marker commands.

Each safe, auto and yolo row checks the worker's actual result and whether
its unique marker was written. The TUI waits for explicit refusals without
sending any approval or dismissal keys, then checks that no permission
popup is visible. An ask would leave the worker waiting instead of returning
the refusal. This cannot be tested by a headless refusal alone.
