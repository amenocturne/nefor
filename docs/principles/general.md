# Design and review

These principles guide work in this repository. They don't prescribe how people
must build their own applications. Start here, then follow the decisions your
change affects, even when the files live elsewhere:

- [Runtime](runtime.md) — engine, executor and process boundaries
- [Configuration](configuration.md) — application choices and reusable libraries
- [Plugins and actors](plugins.md) — independent components and communication
- [Workflows](workflows.md) — MAG, nodes and execution

## Solve the problem at hand

Name the use that fails today. Put security, performance and reliability measures
where the actual threat, bottleneck or failure occurs. Trusted local processes
needn't defend against malicious peers. A network connection can change that
assumption without changing every local component.

**Check:** What would go wrong without this addition, and where?

## Make the right thing easy

If callers must remember a rule, first try to express it in a type, an interface
or a good default. Show actionable failures up front and make the details easy
to retrieve. A convenient default must still leave the user a real choice.

**Check:** What happens when someone takes the shortest obvious path?

## Name the responsibility

Choose names, directories and abstractions that tell a reader what belongs
together. If the best name is `utils`, `helpers` or `misc`, reconsider the
grouping. Add a layer for a real difference in responsibility, not just to
shorten a file.

**Check:** Where would a newcomer look for the next related change?

## Represent meaning directly

Parse and validate values where code starts acting on them. Use distinct types
for things that must not be confused and explicit alternatives for states.
Don't infer meaning from spelling, missing fields or combinations of flags.
Preserve unknown values when forwarding them; never guess how to act on them.

**Check:** Can an invalid or unknown value be mistaken for a valid decision?

## Leave good examples

Prefer better names and simpler structure to explanatory comments. Keep comments
rare: explain a constraint the code cannot express. Don't turn an escape hatch
into advice by explaining how to repeat it. Document public behavior where
people use it, in one place, with examples that run.

**Check:** If someone copied this pattern, would the next change be better?

## Verify thoroughly, keep tests selectively

Use whatever checks establish the change. Keep a test when its failure points
to a distinct, lasting requirement. Searching for a removed feature verifies a
deletion once. Checking that replay never repeats an external effect protects a
promise. Prefer one clear failure to many tests of the same implementation.

**Check:** What would a future failure tell us to fix, and why would it still matter?

## Change one design deliberately

Keep refactoring separate from changes in behavior. A local fix doesn't authorize
changing a neighboring policy. Remove the replaced path in the same change.
Before 1.0, minor releases may break compatibility; patches contain only
compatible fixes and improvements. A config for 0.4.0 need not work on 0.5.0;
a config for 0.5.0 must work on 0.5.1.

**Check:** What behavior changed by agreement, what stayed intact, and how do we know?
