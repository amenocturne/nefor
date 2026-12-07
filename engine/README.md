# nefor

The engine binary. Process spawner, line router, and Lua host.

Startup: parse CLI args, boot the Lua VM with a broker routing sink, run `init.lua`, then spawn plugins and run the broker.

The engine is session-blind: it owns no session ID, writes no persistent session log, and does not parse envelope bodies. The selected Lua composition chooses the session root and wires persistence, replacement, resume, and replay through `lua/libs/sessions` (`libs.sessions`). The example agent therefore preserves session behavior without giving Rust a session concept.
