# Permissions

For agents with the `Default` approval policy:

- **Safe** (interactive default): allow calls the tool judges safe, block denied calls, and ask about uncertain calls.
- **Auto**: allow safe calls and block denied or uncertain calls without asking.
- **Yolo**: run calls without asking even when a valid assessment says uncertain or denied. A valid assessment is still required. Yolo does not grant tool permissions, widen a `ReadOnly` policy, or bypass workflow authority checks. Use it only when you trust the work being run.

Switch with `/safe`, `/auto`, or `/yolo`. The choice is for this session; `--permission-mode` is for every session of this start. `exec` defaults to `--permission-mode auto` and also accepts `--permission-mode yolo`. It rejects `safe` before launch because manual approval requires the terminal. `mag-apply` goes through one gate decision for the workflow as a whole.

`config/settings.lua` holds what the example thinks of Git worktree steps
(`create_worktree`, `open_worktree`) and commands that need no classifier
(`command_fastpaths`, none by default). The classifier's flags are in
`config/classifier.lua`.

The stock file-write policy checks the prepared destination against the actual
working directory, not `PWD`. To include other physically resolved directories,
add them to `write_folders` in `config/settings.lua`; the default
list is empty. Paths must be absolute or start with `~/` (or be `~`).
