# nefor-engine

The engine runs its arguments as one initial command. A socket on that
process’s stdin carries bus commands and replies. The initial process can
publish entries, read the ordered in-memory log, start processes and exchange
opaque lines with them. Process output is reported to the caller, not
published automatically.

The wrapper starts the Lua executor as the initial command. The executor
runs `init.lua`; the composition decides how to interpret messages and
whether to save them. The engine writes diagnostics to stderr.
