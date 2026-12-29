# Runtime

## Protect the engine

The engine runs processes, carries lines and orders the bus. The executor
hosts Lua. Neither knows what application the user is building. Start with
the config, a focused library or a plugin. Extend the executor only when
Lua cannot reach a needed capability.

Design any engine change explicitly. Identify the missing general mechanism
and explain why no ordinary component can provide it with equal authority.
Speed, convenience and use by every current example are not sufficient reasons.

Could a program with no concept of a chat, a model or a tool use the engine
unchanged?

## Keep the libraries optional

A config can use a shipped library, replace part of it or work directly with
processes and messages. Shipping an implementation gives it no special access.
Depend on declared behavior, never a particular function's identity or private
state. A replacement need not use the same technology to do the same job.
