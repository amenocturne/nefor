# Permissions

For agents with the `Default` approval policy:

- **Safe** (interactive default): allow calls the tool judges safe, block denied calls, and ask about uncertain calls.
- **Auto**: allow safe calls and block denied or uncertain calls without asking.
- **Yolo**: run calls without asking even when a valid assessment says uncertain or denied. A valid assessment is still required. Yolo does not grant tool permissions, widen a `ReadOnly` policy, or bypass workflow authority checks. Use it only when you trust the work being run.

Switch with `/safe`, `/auto`, or `/yolo`. The choice persists across sessions within this process. Headless runs accept `--mode safe`, `--mode auto`, and `--mode yolo`. In safe mode, a headless run fails if a call needs interactive approval; the CLI cannot grant it. `mag-apply` goes through one gate decision for the workflow as a whole.
