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

**The log.** Only `Publish` adds to it, and a row is any string. `ReadFrom`
reads it from a position on, first what is there and then what comes. What
programs do is not in the log. It is told once, in its place between the rows,
and waits until the client reads the log.

**A slow program** loses nothing and holds up nobody. No queue and no line has
a limit; the engine's log says how far behind the program is. A program that
stops reading, or writes what is not UTF-8, loses its stdin, and that is logged
as well.

**The end.** The engine exits with the code of `Exit`, or with that of its
client when the client ends. The other programs then see their stdin end.

The client writes to the stdout and stderr of the engine itself, and the
engine logs to stderr. The wrapper `nefor` sends stderr to a file while the
terminal is in use.
