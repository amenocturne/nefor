# Plugins and actors

## Give a plugin one coherent job

A plugin can be a Lua library or use a separate program. Declare the inputs,
outputs, environment, configuration and lifecycle it needs. Keep routing,
translation between vocabularies and application policy in the composition,
not scattered between the endpoints.

**Check:** Can another application use the plugin without impersonating its neighbors?

## Connect actors through messages

Actors keep their own state. Depend on shared message types and functions,
not calls into peer actors or their private data. Include enough information
to match a reply to its request without assuming a particular sender's timing.
Send what changed rather than copying the accumulated history each time.

**Check:** Would a different implementation answering in another valid order still work?

## Separate replay from action

When a config supports replay, use past messages to rebuild local knowledge.
Only live work may cause new external effects. Release accumulated state when
the work it describes ends.

**Check:** What happens if the last saved message describes a request without a result?

## Contain failures

Return errors to callers and communicate failures between actors as messages.
Keep a bad request from taking down unrelated work. On shutdown, settle or
explicitly account for pending requests and stop the work the plugin started.
See [runtime responsibilities](runtime.md) for work crossing processes.

**Check:** If the plugin stops after accepting a request, how does the caller find out?
