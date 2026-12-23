# Startup coverage

- `F-startup-05`–`09`, `12`–`13`: preparation without a turn, broken local
  config, local model precedence, help, invalid mode, and rejection of safe mode
  before either a plain prompt or a write request can run.
- `F-startup/dev-loader`: a CLI turn from a disposable local source tree without Git metadata. The runner stages
  `da` separately; startup has no URL rewrite and allows read-only Git
  queries but no clone. The scenario also checks diagnostics for a missing or invalid
  loader and missing runtime paths.
- `F-startup-05` also completes a CLI turn using the packaged executables
  with a Cargo tripwire and checks the startup error for a missing binary.
- The headless flow also removes the mock provider's selection callback from
  the staged example agent init and checks the startup diagnostic and exit code.
- `F-startup-10`–`11`: the initial positional prompt submits automatically.
  After `resume ID`, a typed follow-up depends on restored history.

The offline runner supplies its own data and session roots, so it does not
exercise the stock `just run-example nefor-agent` launcher (`01`–`03`). First-launch
network download (`04`) is tested separately. `14`–`15` and `17` are source-only
in the spec; `16` needs live login.
