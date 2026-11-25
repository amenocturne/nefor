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
