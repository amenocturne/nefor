# Physical prepared-write drain witness

Run from the checkout on Apple Silicon macOS with a local `da 0.3.0`, a
prepared native Lua dependency tree, and cached Cargo/uv dependencies:

```sh
export CARGO_NET_OFFLINE=true
mkdir -p tmp
cargo build --locked -p nefor --no-default-features --features private-broker --bin nefor-private-broker
cp target/debug/nefor-private-broker tmp/nefor-private-broker-lua-free
cargo build --locked -p nefor --features private-executor --bin nefor --bin nefor-private-executor
cargo build --locked -p mag-plugin -p basic-tools-plugin -p tool-gate-plugin -p mock-plugin -p git-worktree-plugin
for case in release deadline; do
  uv run --offline --no-project --python-preference only-managed python \
    engine/tests/prepared_write_drain/witness.py "$case" \
    tmp/nefor-private-broker-lua-free target/debug "$(command -v da)" \
    "$NEFOR_LUA_DEPENDENCIES_ROOT"
done
```

The fixture copies the stock composition and uses the existing file-approval
program and mock provider. It supplies the approval instead of a frontend. A
stdio tap holds the real basic-tools terminal verbatim on the original peer
connection. The controller releases it only after the standalone broker logs
that it accepted shutdown; it never changes the configured grace or the
monotonic deadline on the private MAG envelope. The deadline case never
releases the line. Wire traces, peer PIDs, report and session files are retained
in the printed non-Git temporary directory. The private binaries run directly;
this is not an installer or TUI acceptance run.

One matching artifact and MAG ACK are evidence of MAG recording its own slot,
not of a Sessions append or a clean persisted session close. The deadline case
asserts no redispatch in that generation, not recovery across a restart.
