# A review loop in three styles

The implementer submits a patch. An objection sends the reason back to the
implementer. Approval starts the checks. Only a passing script finishes with
`Done`. A failing script sends its output and exit status back for revision.

Only the user step accepts the workflow’s initial `Unit`. The checks require
a distinct `ReviewerOk` so they can start only after approval. Both kinds of
failure carry `Feedback`, so they converge on the same retry step.

The [reviewer and script](lib/review.mag) share **one budget of three retries**. For
example, after an objection, a failed check and another objection, the next
failure asks the same implementer for one final explanation. The request
includes the last failure. The answer becomes `Stuck` and goes straight to the
caller. A model failure becomes `AgentFailed`. Set the budget with `run(n)`
in any of these modules.

- [Explicit](lib/explicit.mag) spells out each decision and the edge back to the implementer.
- [Inferred](lib/inferred.mag) lists the steps. Their input and output types decide the routes.
- [Hierarchical](lib/hierarchical.mag) orders the script and its exit-code handling with
  `chain`, derives a verification step from it and the reviewer, then derives the outer loop.

Each agent has a fixed role. The test stage pairs each implementer reply with
the request that prompted it. [A Lua function](../../../../plugins/mag/tests/full/phase.lua)
reads that request to distinguish patch submission from final reflection.
This adapter is a fixture. The example uses the MAG plugin and the example
agent's Lua nodes with scripted model responses and simulated command results.
It runs no real checks on a patch and needs no model account.

## Run the experiment

From the repository root, exercise all three workflows through the test stage.

```sh
just --no-dotenv test rust mag_plugin_full -- derive::
```

With a sibling MAG checkout at the commit pinned in Cargo.toml and its release
CLI built, compile any of the five entrypoints from the repository root.

```sh
mag=${MAG_ROOT:-$(git rev-parse --path-format=absolute --git-common-dir)/../../mag}
d=examples/nefor-agent/tests/derive
mkdir -p tmp/review
for entry in explicit inferred hierarchical preview grouped; do
  "$mag/target/release/mag" compile "$entry.mag" --source-dir "$d" \
    --module-root "$mag/lib" --module-root mag/lib \
    --module-root examples/nefor-agent/mag/lib --module-root "$d/lib" \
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
