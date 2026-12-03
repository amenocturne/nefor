# Composed PTY test: replacement refusal after retirement

From the exact source checkout on Apple Silicon, with the offline Cargo cache,
Bun, uv, managed `tui-driver` and an existing local `da` executable:

```sh
cargo build --offline --locked --workspace --bins
mkdir -p tmp
out=$(mktemp -d tmp/replacement-refusal.XXXXXX)
uv run --offline --no-project -- python -B wrapper/tests/test_replacement_refusal.py \
  "$out/run" "$(command -v tui-driver)" "$(command -v da)"
```

This runs the checkout's `target/debug/nefor-wrapper`, `nefor` engine,
`nefor-connector`, `nefor-tui` and `mock-plugin`. It uses a fresh data and
config copy, an explicit local classifier package, and a no-IP sandbox that
allows the private Unix sockets. No installer or personal config is used.

The first PTY saves a valid target journal. The test starts a different active
session, asks to resume the target, and observes that the old session's
correlated writer flush succeeded. The test-only Lua entrypoint renames the
target at replacement boot: the old engine already accepted the target and
retired, but the new engine has not yet run the example config. No timer or mocked
protocol response controls the order. The unmodified example config handles the
missing path. The trace checks the refusal is correlated and happened before
verified append, history seeding or input submission.

The real TUI renders the reason, then `/new` starts the next engine without a
flush from the unopened one. The test requires the same TUI PID, one alternate
screen enter/leave pair, durable completion of a fresh mock turn, no repeated
startup prompt, byte-identical moved target and retired journal, exit 0, and
no observed child or socket left behind. Screens, process snapshots, journals,
engine logs and the PTY driver bundles are preserved under the output directory.

This is not installed-launcher evidence. The deterministic hook needs the
composed config; the stock launcher requires a matching installation and example config and
does not supervise composition overrides. The case covers a missing journal
before verified append, not concurrent changes during append or a second
recovery run through `/resume`.
