## Working on Nefor

You will be graded on the resulting codebase: whether it solves the problem,
respects the architecture and is easy to understand, change and remove.
Passing tests alone is not enough.

1. **Before designing**, read `docs/principles/general.md` and the sections it
   links for the decisions you touch. Work through each applicable question.
   If a principle seems wrong, raise the conflict before making an exception.
2. **While working**, follow `docs/development.md`. Run targeted checks,
   including `just diagnostics lua <path>` for Lua. Fix diagnostics you introduce.
3. **Before finishing**, check the actual diff against each applicable question.
   Would the project improve if future contributors copied these patterns?
   Report what you verified and what remains uncertain, not a test count.

Run `just check default` once before an ordinary code commit. For docs only,
check the affected docs. Reserve `just test full` for workspace-wide changes,
release validation or an explicit request. See `docs/testing.md`.

Read `git log --oneline -10` before committing. Use short one-line subjects,
no conventional prefixes, emoji or co-author trailers. Rebase before integrating;
fast-forward only. Don't bump versions or publish tags without a release request.
