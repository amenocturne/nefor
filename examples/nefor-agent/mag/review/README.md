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

## Change one part of the loop

The [custom review](custom.mag) replaces the reviewer and shortens the
timeout. Both edits happen on a recipe, before `build` connects the steps.
The reviewer must still accept `TextAnswer` and return `Reviewed`. A script
returning a process result in its place would fail to compile.

To run two recipes side by side, import `sequence` from `nefor` and give
each its own name with `sequence([loop.build("normal", original), loop.build("quick", quick)])`.
Choose independent tasks or separate working directories if both can edit files.

A [lens](../../../../plugins/mag/lib/nefor/lens.mag) reads and replaces one part of a
value. In the example, `loop.job % loop.test % loop.timeout` follows three
lenses to reach the timeout. The library also names this path `loop.test_timeout`.

Use `^@` to read, `@~` to replace and `%~` to change the current value.
Each edit is a function, so `&` applies the edits in order. To double only
timeouts given in minutes, add `^@` and `%~` to the example's lens imports
and try this with its `original` and `duration`.

```mag
let before = original ^@ duration
let longer = original & (duration %~ |limit| => match limit {
  case Minutes(n) => Timeout.Minutes(int_mul(n, 2)),
  case _ => limit,
})
```

The same operations are available as `lens.compose`, `lens.get`, `lens.set`
and `lens.modify` with `import nefor.lens as lens`.

## Run with the example agent

The [default mock](../../mock-provider/init.lua) follows a script. To try the
loop with scripted answers, [check it offline](#check-offline). For your own
task, [choose a model](../../docs/configuration.md#models) and start the agent
in the project. The workflow can edit files there and runs the check there.

Set the task, check command and retry count in the `Job` below. The initial attempt
doesn't count as a retry. With `retries: 0`, the first objection or failed check sends
the implementer straight to `Reflect`. Ask the lead to write the workflow to
`review.mag` with `mag-write-file` and show you `mag-preview` before `mag-apply`.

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

To show the loop in the preview, remove `compile_graph` from the first import,
add `import nefor.preview.{preview}` beside it and replace the last line with
this expression.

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

For a real file edit and a failing `grep`, see [the scripted review
test](../../tests/agentic_cli_mock_e2e/checks.rs). It shows what the lead,
implementer and reviewer each need to answer to reach `Stuck` with no retries.

The lead can inspect the code with `mag-inspect`. Ask for
`{"query":"source","target":"review.inferred"}` or name `review.steps`
to see the individual steps. The example uses its own compiler plugin.

With the [standalone MAG CLI](https://github.com/amenocturne/mag) on your
path, you can also compile all six entrypoints from the repository root.

```sh
d=examples/nefor-agent/mag/review
mkdir -p tmp/review
echo 5 >tmp/review/corrections.json
echo false >tmp/review/compact.json
for entry in explicit inferred hierarchical custom preview grouped; do
  mag compile "$entry.mag" --source-dir "$d" \
    --module-root plugins/mag/lib \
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
