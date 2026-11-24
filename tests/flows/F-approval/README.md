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
