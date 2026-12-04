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
for case in live live-cutoff live-timeout live-disconnect release deadline no-writer replaced-writer; do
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

The fixture alone opts Sessions into recording the prepared-write drain. A
Sessions-targeted submit commits the writer before cutoff, without starting an
extra provider turn. The release case compares the one synced journal event
with the exact MAG ACK body and verifies a fresh, strict import of that journal
under its original session ID. No MAG, provider, or native tool is started for
the import. The settled row is diagnostic provenance, not a graph result or
`session_end`.

The deadline case withholds the native terminal and checks that the committed
journal prefix is untouched despite the native write. The no-writer case
receives the actual MAG ACK and artifact but declines the append without a
committed journal. Neither case retries native execution.

The replaced-writer case renames the open journal after cutoff and puts an
identical copy at its path. It checks that neither file receives a row, the
Sessions recorder reports identity uncertainty, and no clean finish is claimed.

The live cases let the native terminal take the ordinary path. They check one
persisted ToolHandle and one provider continuation, with no private slot
artifact or diagnostic. Only the live case forwards MAG's ACK before cutoff
and expects a completed drain. The other cases delay the actual ACK past
cutoff, leave it undelivered until the deadline, or disconnect the MAG owner
without delivering it. None retries the write or offers the private terminal.
