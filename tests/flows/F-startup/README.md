# Startup coverage

- `F-startup-05`–`09`, `12`–`13`: preparation without a turn, broken local
  config, local model precedence, help, invalid mode, and both headless
  safe-mode outcomes. The CLI overhaul will replace `12`–`13` with an earlier
  safe-mode refusal.
- `F-startup/dev-loader`: a CLI turn from a disposable, unpublished checkout
  with only the engine version binding set to its commit. The runner stages
  `da` separately; startup has no URL rewrite and allows read-only Git
  queries but no clone. The scenario also checks diagnostics for a missing or invalid
  loader and missing runtime paths.
- `F-startup-05` also completes a CLI turn using the packaged executables
  with a Cargo tripwire and checks the startup error for a missing binary.
- The headless flow also removes the mock provider's selection callback from
  the staged example agent init and checks the startup diagnostic and exit code.
- `F-startup-10`–`11`: initial and resumed TUI prompts generate answers without
  keyboard submission. The resumed answer depends on restored history.

The offline runner supplies its own data and session roots, so it does not
exercise the stock `just run-example` launcher (`01`–`03`). First-launch
network download (`04`) is tested separately. `14`–`15` and `17` are source-only
in the spec; `16` needs live login.

For the opt-in native acceptance trial, the owner can run
`bash tools/trial-example-packages.sh FULL_REVISION` on a supported native host
with the [packaging prerequisites](../../../docs/source-install.md#pinned-native-runtime-packaging)
and GNU `timeout`. Pass the full commit ID for the clean checkout's HEAD. The
commit must be reachable from a local branch for the trial's Git clone.

`just package` may use Cargo and native build dependencies. After packaging,
startup runs with disposable HOME and XDG roots and with Cargo, rustc and
rustup replaced by failing tripwires.

The trial makes two disposable copies of the packaged example agent and changes only
the stamped pin in the mismatch copy. Expect that copy to exit 2 with both
commits and install guidance before Git runs. The matching copy must clone the
pinned loader and Lua sources, install the pinned `da`, and complete a mock CLI
turn with the shipped processes and no Rust toolchain calls. Artifacts and logs
remain under `tmp/`.

Both Nefor Git clones (loader and package) use a process-local URL rewrite to
the local checkout. There is no public Nefor fetch, so this does not validate
public availability of the pins. Other dependencies (including `da`) can still
use the network. The trial does not push or publish.
