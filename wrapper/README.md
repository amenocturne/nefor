# Staged wrapper handoff (Unix)

From the checkout, build `cargo build --locked -p nefor -p nefor-wrapper` and run
`uv run --offline --no-project wrapper/tests/test_next_session.py`. Nothing is installed.
The fixture stages `nefor-wrapper` as `nefor` outside the data root and the unchanged engine and connector as `data/bin/nefor-engine` and `data/bin/nefor-connector`. Neither private executable is found via PATH. `target/debug/nefor` and `just run-example` remain the existing launcher.

The positional data and config directories belong only to this experiment. Each launch gets a private Unix listener; the engine passes `run --channel PATH` through to Lua without opening it. The fixture starts the connector as an ordinary subprocess, not a bus peer. Engine stdout and stderr are not protocol streams.

Only the lifecycle exchange is implemented: one JSON line `{"next_session":{"permission_mode":"auto","resume":"id"}}` (`resume` omitted for new), acknowledged with `{"accepted":true}`. This is a staging detail, not a public protocol. The config flushes and requests graceful shutdown. The wrapper waits for successful child exit and reaps it before passing the requested arguments to a replacement; exit without a request ends the wrapper. A real TUI session switch and public launcher cutover are separate work.
