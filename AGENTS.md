<!-- Generated from docs/zen.md and docs/agent-instructions.md by just agents. -->

# The Zen of Nefor

Nefor gives you building blocks. An agent is one thing you can build.\
The less the engine knows, the more you can build.\
MAG describes. Nefor executes.

Libraries provide mechanisms. Configurations make decisions.\
Examples demonstrate possibilities. Other configs stand on their own.\
Plugins know their job, not their neighbors.\
Actors share messages, not state.

Make choices visible and plumbing easy to reuse.\
Repeat decisions, not mechanisms.\
Pass values, not names.\
A component should be as easy to replace as it is to introduce.

Solve problems where they arise.\
Make doing the right thing easier than doing the wrong thing.\
Make important information visible and details easy to find.

Represent meaning directly. Never guess what can be known.\
Every resource has an owner. Every operation has an end.\
Errors are values. Failures must be observable.

A good name tells you where to look.\
A good structure tells you where to put things.\
Let the code explain itself. Comment on what it cannot say.

Verify thoroughly. Keep tests selectively.\
Change behavior deliberately.\
When a design is replaced, remove it. History belongs in Git.

**Existing code is evidence, not authority.**\
**A violation of these principles is a defect, not a precedent.**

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
