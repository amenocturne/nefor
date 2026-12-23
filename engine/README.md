# nefor-engine

The engine runs its arguments as one initial command on Unix. A socket on
that process’s stdin carries LF-terminated JSON commands and replies. The
wrapper uses the Lua executor as this client; the executor runs `init.lua`.

`Spawn` takes a command and a nonempty name chosen by the client. Names must
be unique among processes, not among control connections. Each UTF-8 stdout
line is one message. Only LF is removed: blank lines are empty messages,
CR is data, and final unterminated text arrives before EOF. The engine sets
no line-size or queue cap. It reports slow readers without dropping messages.

Only `Publish` appends to the ordered in-memory log. Each row is an opaque
string. `ReadFrom` opens a stream at a one-based position for replay and
later appends. Stdout, stderr, pipe faults and exits queue for the spawning client
until it opens a read. These observations are live only; neither they nor
direct writes to process stdin enter the log.

A failed spawn returns an error to the caller. For a running process,
the engine drains stdout and stderr before reporting exit. An ordinary process exit
does not stop the engine. An explicit `Exit` or termination of the initial
command does.

The engine writes diagnostics to stderr. The executor forwards child stderr
unless the config provides a handler. The wrapper normally appends
engine stderr to a file for the TUI and leaves it on stderr for headless runs.
