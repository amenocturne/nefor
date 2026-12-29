# Workflows

## Keep MAG independent

MAG constructs typed data. Nefor's libraries describe graphs; the workflow
runtime executes them. The config supplies node implementations and product
choices. Importing a general mechanism must not require an agent's settings.

**Check:** Can you describe a shell workflow without supplying a model or a tool catalog?

## Build agents from ordinary nodes

Try existing nodes and edges before adding a primitive. A subgraph exposes
typed inputs and a result like any other node. Keep each instance's state
private. Make it clear when a loop revisits an instance and when work gets
a fresh one.

**Check:** Can you replace a step or reuse the subgraph without special treatment by the scheduler?

## Judge effects by what runs

Keep the tool a model sees separate from the action that performs the work.
Base approval on the operations the compiled workflow can perform, not its
name or preview. Composing or delegating work cannot increase its permissions.

**Check:** Can nesting the same action inside a workflow bypass a restriction on calling it directly?
