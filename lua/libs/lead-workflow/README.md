# lead-workflow

The tools with which an agent writes, checks, starts and stops workflows in MAG:

| Tool | What it does |
| --- | --- |
| `mag-write-file {file, new_string, old_string?}` | Writes a source file, or replaces the one place that has `old_string`. |
| `mag-inspect {query, target}` | Reads declarations, docs, source, inferred types or the value of a file’s final expression. |
| `mag-preview {file}` | Compiles a file and shows the full node tree and any preview the author supplied. |
| `mag-apply {file, content?}` | Writes `content` to the file if given, compiles it and runs it as a new workflow. |
| `mag-status {run_id?, outputs?}` | Shows workflow status, or lists the outputs of one ended run. |
| `mag-terminate {run_id}` | Stops a workflow and waits until it has stopped. |

What a model is told about them is in [`tools.lua`](tools.lua).
[`init.lua`](init.lua) explains how a call goes and which file does what.

## Asking the compiler

Before writing a file, try `{"query":"browse","target":"nefor"}` for a list of
declarations, `{"query":"doc","target":"nefor.Node"}` for the definition, or
`{"query":"source","target":"review.inferred"}` for a whole module.

Each caller’s workspace is a module root alongside the configured libraries.
For example, a caller can write `checks/helpers.mag` and import `checks.helpers`
from another file. These roots govern module lookup. A manually linked module
can still point outside the workspace.

After writing `probe.mag`, ask `{"query":"type","target":"probe.mag"}` to see
the inferred types of its bindings and final expression. Use `eval` to get
the expression’s JSON value too. Both read the caller’s files with the same
imports and host inputs as a preview. Neither starts a workflow.

## Results

`mag-preview` always returns the complete `workflow_tree` for a valid workflow.
If the file uses `nefor.preview.preview`, its text appears separately as
`workflow_preview`. Treat it as the author's description. A group can hide
steps in that description. The tree shows grouping. Routes determine execution
order. `mag-apply` checks permissions on the compiled program before starting it.

Once work starts, the tree counts task and command firings, command exits,
signals and timeouts. It shows the verdict names chosen by `by_exit_code`
and counts each retry (`Again`). These counts appear under `nodes[].counts`
in the current session’s `mag-status` and `logical_nodes[].counts` after
reopening it. A static preview or launch receipt shows the plan alone.

A workflow that ends within a few seconds (the option `quick_workflow_ms`) is the result of the
`mag-apply` call. A longer one gives back a `run_id` at once, and its result comes later:

- to the lead as a message, which begins a turn or goes into the one that runs. When the user has
  stopped the workflow, the lead hears of it with the next prompt;
- to an agent inside a workflow in the same way. What such an agent answers while a workflow it
  started still runs isn't its result; the answer after the last one is.

For a typed result the agent sees the MAG type name and the value. For example,
`{"type":"List<Bool>","value":[true,false]}` is the `result` of a quick call or the
output in a later message. A later `TextAnswer` comes as plain text. The session's
`mag.run_result` keeps the full type definition and identifiers.

When the user stops the lead’s turn, the gate withdraws a launch still awaiting approval.
A workflow already launched gives its receipt immediately and delivers its result later.

The lead can look at and stop any workflow, another agent only those it started. Changing a
source file never changes a workflow that runs.

After a session is opened again, `mag-status` and the sidebar still list workflows that
had ended, with their nodes and how each ended. A workflow that was cut off is not
continued and not listed.

## Reusing an output

Ask `mag-status` with `{"run_id":"…","outputs":true}`. Each row names the
actor, wire, MAG type and `arrival_id` of one output. A reviewer that answered
twice has two distinct arrivals. The values stay in the session journal.

With the example agent, import `prior` from `nefor`. It works like `source`.
For example, given a reviewer that takes a `TextAnswer`, use
`prior<TextAnswer>("report", run_id, arrival_id) >>> reviewer` to review
the exact report again without repeating the work that produced it.

Only confirmed endings count. A failed workflow can have useful outputs,
including after reopening the session. A crash with no recorded ending
leaves nothing eligible. Workers can read only workflows they started.
Preview and apply check all references and exact MAG types before any node
runs. A config supplies `visit_session` from its sessions actor and the
`prior` node to enable this.

## Approval

A workflow is judged as a whole, once, before it starts. MAG says what each node may
do (`factory_approvals`). A command counts as the config's classifier
says, and a node that only routes values or asks a model is safe. The workflow is
as doubtful as its most doubtful node, and that is the tool's answer to the
[gate](../../../plugins/tool-gate/README.md), which asks, runs or refuses. A refusal lists
the nodes:

```text
tool `mag-apply` was not run: your approval policy is ReadOnly and the workflow declares 2 nodes not shown to be allowed under the ReadOnly approval policy:
- node `build` (shell script) `make all`: not shown to be read-only
- node `clean` (shell script) `rm -rf build`: forbidden by the command classifier
```

What runs is exactly what was judged, so the file may change meanwhile. A command that is only known when
the workflow runs is "unsure". An agent in the workflow can't have a wider policy than
the agent that starts it. A node that can't be judged is an error, not a guess.

A config supplies the judgement of commands as `decide_capability(capability,
policy, args)`, an option of `new`.

## Where the files are

Each agent has a folder of its own in the session's folder, and its tools reach no other:

```text
<sessions folder>/<session id>/mag/
  lead/                              the lead's
  runs/<run id>/<node>/…/<node>/     an agent's in a workflow, named after its nodes in the sidebar
```

The lead finds its files again whenever the session is opened. Letters other than lowercase ones, and signs
that not every file system tells apart, are written as `%XX` in folder names.

A folder appears with its first file, together with a `mag.toml`. A program can import
modules from its agent's folder and from the module folders of the config, which is where
modules for several agents belong.
