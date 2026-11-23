# Startup coverage

- `F-startup-01`: the staged example uses its default mock without credentials.
  This exercises the binary directly, not the `just run-example` wrapper.
- `F-startup-05`–`09`, `12`–`13`: preparation without a turn, broken local
  config, local model precedence, help, invalid mode, and both headless
  safe-mode outcomes. The CLI overhaul will replace `12`–`13` with an earlier
  safe-mode refusal.
- `F-startup-10`–`11`: initial and resumed TUI prompts generate answers without
  keyboard submission. The resumed answer depends on restored history.

The offline runner supplies its own data and session roots, so it does not
check the stock launcher's example session/log paths (`02`–`03`). First-launch
network download (`04`) is tested separately. `14`–`15` and `17` are source-only
in the spec; `16` needs live login.
