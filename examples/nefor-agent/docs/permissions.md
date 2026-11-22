# Permissions

- **Safe** (interactive default): allow calls the tool judges safe, block denied calls, and ask about uncertain calls.
- **Auto**: allow safe calls and block denied or uncertain calls without asking.
- **Yolo**: skip the approval judgment. Use this mode only when you trust the work being run.

Switch with `/safe`, `/auto`, or `/yolo`. The choice persists across sessions within this process. Headless mode requires `--mode auto` or `--mode yolo`. Tool policy still describes the action being requested; permission mode determines how the gate treats that judgment. `mag-apply` goes through one gate decision for the workflow as a whole.
