# nefor-engine

`nefor-engine <command> [arguments]` starts that command and serves it. The
command is the engine's client. Its stdin is a socket that carries commands
and frames, one JSON object a line; [`src/protocol.rs`](src/protocol.rs) lists
them. In nefor the client is the Lua executor, which runs `init.lua`.

**Programs.** `Spawn` starts one under a name that no other running program
has. Each line it writes to stdout is one message in UTF-8. Only the line feed
is taken off: an empty line is an empty message, a carriage return stays, and a
last line without a line feed arrives too. Its exit is reported after the last
of its output, and stops nothing else.

**The log.** Only `Publish` adds to it, and a row is any string. The client is
told each row once, and the engine doesn't keep it: whoever needs old rows
keeps them. What programs do is not in the log, but is told in its place between
the rows.

**A slow program** loses nothing and holds up nobody. No queue and no line has
a limit; the engine's log says how far behind the program is. A program that
stops reading, or writes what is not UTF-8, loses its stdin, and that is logged
as well.

**The end.** The engine exits with the code of `Exit`, or with that of its
client when the client ends. The other programs then see their stdin end.

The client writes to the stdout and stderr of the engine itself, and the
engine logs to stderr. The wrapper `nefor` sends stderr to a file while the
terminal is in use.

## Principles

**Protect the engine.** The engine runs processes, carries lines and orders the
bus; it knows nothing about the application being built. Follow the placement
ladder before changing anything here:

1. the config that needs it,
2. a Lua library, when more than one config shares the mechanism,
3. a plugin, when it needs a separate program or standalone unit,
4. the executor, for host, OS or codec capabilities Lua lacks,
5. the engine, only when no ordinary component can provide the general mechanism
   with equal authority.

Design any engine change explicitly before editing code. Identify the missing
general mechanism and explain why no ordinary component can provide it. Speed,
convenience and use by every current example are not sufficient reasons.

Could a program with no concept of a chat, a model or a tool use the engine
unchanged?
