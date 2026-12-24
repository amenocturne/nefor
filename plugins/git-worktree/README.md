# git-worktree

Creates, opens and finds Git worktrees. The worktree steps of a workflow
(`nefor.worktree` in MAG) use it, and so does the search for instruction files.

It knows nothing about nefor. It writes `{"ready":true}`, then answers one request per
line, in the order in which they finish:

```text
in:  {"id":"7","operation":"git_worktree_root","args":{"directory":"/repo/src"}}
out: {"id":"7","output":{"ok":true,"root":"/repo"}}
```

| Operation | Arguments; paths are absolute | What it does |
| --- | --- | --- |
| `git_worktree_create` | `repository`, `path`, `branch`, `base` | Makes a new branch from the commit `base`, and a worktree for it. If one of them exists, that is an error. |
| `git_worktree_open` | `repository`, `path`, `branch` | Checks that this worktree exists and has this branch. Changes nothing. |
| `git_worktree_root` | `directory` | Says which worktree the folder is in. |

A failure is `{"ok":false,"error":{"operation","kind","message"}}` in `output`. A line that isn't a request is
reported on stderr and skipped.

There is no operation to merge or remove a worktree: what it makes stays.

When its stdin ends, it stops the Git commands that run, writes their results and exits. What
they have done by then stays done.
