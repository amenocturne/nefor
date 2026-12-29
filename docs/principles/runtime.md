# Runtime

## Protect the engine

The engine starts processes, carries lines and orders the bus. The executor
hosts Lua. Neither decides what an application does. Try the config first,
then a focused library or plugin. Extend the executor only for capabilities
Lua cannot reach. Design an engine change explicitly and only for a general
mechanism no ordinary component has the authority to provide.

**Check:** Why must this live here? Could a program with no models, tools, sessions or actors use it unchanged?

## State the contract

Where implementations can be replaced, released separately or read each other's
saved data, state what crosses the boundary, who validates it, and which behavior
is stable. Include failure and shutdown. Take identity from the boundary that
establishes it, not a claim in a payload. Don't freeze incidental details.

**Check:** Could someone implement the other side without reading this implementation?

## Account for work and resources

Identify who may start, change, cancel and settle work. Make transfers explicit,
including who resolves an uncertain outcome. Release resources when the owner
stops unless another owner accepts them. A process exiting doesn't prove its
children stopped or its effects were undone.

**Check:** If either side stops halfway through a handoff, who can finish or clean up?

## Make loss observable

Communicate acceptance, effects, cancellation and final outcomes to the code
that must act on them. A log line alone cannot settle a request. Only discard
work under an explicit policy that accounts for the loss. Don't report success
while required work is outstanding or turn an unknown outcome into a known one.

**Check:** How can a caller distinguish completion, interruption and an unknown result?
