# Startup coverage

- `F-startup-05`–`09`, `12`–`13`: preparation without a turn, broken local
  config, local model precedence, help, invalid mode, and both headless
  safe-mode outcomes. The CLI overhaul will replace `12`–`13` with an earlier
  safe-mode refusal.
- The headless flow also removes the mock provider's selection callback from
  the staged starter init and checks the startup diagnostic and exit code.
- `F-startup-10`–`11`: initial and resumed TUI prompts generate answers without
  keyboard submission. The resumed answer depends on restored history.

The offline runner supplies its own data and session roots, so it does not
exercise the stock `just run-example` launcher (`01`–`03`). First-launch
network download (`04`) is tested separately. `14`–`15` and `17` are source-only
in the spec; `16` needs live login.

For the opt-in native acceptance trial, the owner can run
`bash tools/trial-starter-packages.sh` from the clean cutover branch on a
supported native host with the [packaging prerequisites](../../../docs/source-install.md)
and GNU `timeout`. The trial uses `just package`, then makes two disposable
copies of the packaged starter. Expect the mismatching copy to exit 2 with
both commits and install guidance, before Git runs; expect the matching copy
to clone the pinned manager, build the real nefor package, and install `da`
without starting a provider. Artifacts and logs remain under `tmp/`.
The process-local Git URL rewrite makes unpublished Nefor commits available
without a push. It does not verify the public Nefor fetch; public dependencies
(including `da`) still use the network. No remote release is created.
