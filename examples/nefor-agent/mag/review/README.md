# A review loop in three styles

The reviewer approves the patch. The tests fail. Who gets to say it’s done?

The implementer changes the files and tells the reviewer where to look. A
reviewer can request changes or allow the script to run. Only exit code zero
gives `Done`. Even a confident approval cannot override a failing check.

An objection and a failed check both go back to the same implementer. One
carries the reviewer’s reason, the other the script’s output and exit status.
Both carry `Feedback`, so they share **one budget of three retries**. After
an objection, a failed check and another objection, the next failure asks the
implementer for one final explanation, with the last failure and the history
of earlier attempts.

Start at [inferred.mag](../lib/review/inferred.mag). The `+` signs collect
steps. To find out which step runs next, look at the types in
[steps.mag](../lib/review/steps.mag). Only the user step accepts the initial
`Unit`. Only the reviewer can give the `Reviewed.Approved` that starts the checks.

The graph pairs the request kind with the answer using `distribute`. Even if
the model asks to try again, a reply to `Reflect` goes straight to the
caller as `Stuck`. A model failure becomes `AgentFailed`. The prompt asks
for no further edits on reflection. The implementer keeps its write tool
throughout the conversation.

For comparison, two other ways to write the same workflow are included.

- [Explicit](../lib/review/explicit.mag) spells out each decision and the edge back to the implementer.
- [Hierarchical](../lib/review/hierarchical.mag) orders the script and its exit-code handling with
  `chain`, derives a verification step from it and the reviewer, then derives the outer loop.

## Run with the example agent

In a Rust project, ask the lead to write this workflow to `review.mag` with
`mag-write-file`, then use `mag-preview` to inspect it before `mag-apply`.
Choose the task, command and retry count here. The workflow uses the current
model, can change the working directory’s files and runs the command there.

```mag
import nefor.{ShellScriptParams, Timeout, compile_graph}
import review.steps.{Job}
import review.inferred.{run}

let job = Job {
  task: "Add a quiet option.",
  test: ShellScriptParams {script: "cargo test", cwd: ".", timeout: Timeout.Minutes(20)},
  retries: 3,
}

compile_graph(run(job))
```

To show the loop in the preview, import `nefor.preview.{preview}` and replace
the last line with this expression.

```mag
preview(run(job), [["work", "implement"], ["work", "test"], ["work", "retry"]])
```

With `mag-preview`, the short version appears above the full workflow tree.
Use `mag-apply` on the same file. The graph that gets checked for approval
and run is unchanged.

## Check offline

From the repository root, exercise all three workflows through the MAG plugin
and the example agent’s Lua nodes. The test scripts the model’s answers and
simulates the shell command. It needs no model account.

```sh
just --no-dotenv test rust mag_plugin_full -- derive::
```

Set `MAG_ROOT` to a MAG checkout at the commit pinned in Cargo.toml with its
debug CLI built. Compile all five entrypoints from the repository root.

```sh
mag=${MAG_ROOT:?Set MAG_ROOT to your MAG checkout}
d=examples/nefor-agent/mag/review
mkdir -p tmp/review
echo 5 >tmp/review/corrections.json
echo false >tmp/review/compact.json
for entry in explicit inferred hierarchical preview grouped; do
  "$mag/target/debug/mag" compile "$entry.mag" --source-dir "$d" \
    --module-root "$mag/lib" --module-root mag/lib \
    --module-root examples/nefor-agent/mag/lib \
    --input answer_corrections=tmp/review/corrections.json \
    --input agents_compact=tmp/review/compact.json \
    > "tmp/review/$entry.json" || exit 1
done
jq -r '.preview[]' tmp/review/preview.json
jq -r '.preview[]' tmp/review/grouped.json
```

[Preview](preview.mag) shows the reviewer and script individually.
[Grouped](grouped.mag) shows them together as `verify`. Both wrap the same
executable as [hierarchical.mag](hierarchical.mag). The arrow ↩ points to
an earlier step in the listing. To inspect the constructor tests on each route,
use `nefor.preview.lines` on the compiled program.
