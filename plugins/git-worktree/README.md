# git-worktree

Creates, opens and locates Git worktrees. Create and open back MAG's
`nefor.worktree` library.

It executes three distinct operations:

- `git_worktree_create` creates a new branch and worktree. Existing paths or local branches are errors; creation never adopts.
- `git_worktree_open` validates an existing repository/path/branch triple without changing it. Opening never creates.
- `git_worktree_root` takes `{ directory }` (an absolute directory path) and asks Git for the containing worktree root. It runs only `git -C <directory> rev-parse --show-toplevel`, inheriting the plugin's environment and retaining Git's discovery and trust checks. It does not choose an instruction scope when Git cannot return a root.

Create and open require explicit absolute repository and worktree paths. Successful worktrees outlive the plugin request and the MAG run; this plugin has no removal, merge, inventory, or cleanup surface.

## Input and output

The plugin speaks JSON lines and knows nothing about nefor. It first writes
`{"ready":true}`, then reads one request per line on stdin and writes one
result per line on stdout, in completion order:

```text
in:  {"id":"7","operation":"git_worktree_root","args":{"directory":"/repo/src"}}
out: {"id":"7","output":{"ok":true,"root":"/repo"}}
```

On success, `output` is `{ ok: true, worktree }` for create/open or
`{ ok: true, root }` for root discovery. A failure returns
`{ ok: false, error: { operation, kind, message } }` with no root or worktree.
A line that is not a request is reported on stderr and skipped.

The plugin defines no model-facing tools. The `git_worktree_create` and
`git_worktree_open` tools — descriptions, parameter schemas, display contracts,
argument validation, and tool-gate advertisement — are Lua definitions in
[`lua/libs/git-worktree`](../../lua/libs/git-worktree/init.lua), built with
[`libs.tool`](../../lua/libs/tool/init.lua). Its owning actor,
`libs.compositors.tools.git_worktree_actor_spec`, carries Actions requests to
it and its results back, and announces `git-worktree.hello` on the bus once the
plugin is ready.

## Teardown

Each Git command runs as the leader of its own process group. At EOF on stdin
the plugin stops starting commands, kills the groups of the commands still
running, reaps their leaders, writes the results they produced and exits.
Effects already made stay: there is no retry or deletion during teardown, and
callers must treat accepted effects as unknown if the process disappears
before a result.
