# core

Provides the primitives every bus consumer depends on: envelope construction, the actor runtime (which also hands each process's stdout lines to the actor that spawned it), ID minting, and history-replay helpers.

Shipped as a library, not a plugin. Require as a bundle (`require("core")`) or granularly (`require("core.envelope")`, `require("core.actor")`, etc.).

Independent generic libs live under `lua/libs/`; plugin-specific helpers live alongside their plugin.
