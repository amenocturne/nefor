# Example agent session switch through the wrapper

`example-session-switch.json` runs two real example agent turns in a PTY with the
scripted mock provider, switches to a blank session with `/new`, then selects
the original session in `/resume`. A real file read generates the instruction
notice that must reappear before the next prompt. The mock checks the ordered
user history on the first new turn after resume; its reply exposes the model
and working directory the lead actually used. The scenario finishes with
`/quit` and requires exit 0.

The companion check reads the driver bundle, engine log and flushed session
file. It distinguishes engine replacement from an in-process switch (three
engine boots), checks that the terminal never leaves the alternate screen during
either switch, and checks for one saved transcript, ordered submissions, and no
second recorded file read. It does not depend on private-channel tracing.

**Activation:** the current example agent still uses the engine-first launcher. When
the stock launcher and example agent open sessions through the wrapper, add this
scenario to `just test-tui-scenarios`, using its existing launcher and package
preparation. Give it a fresh `NEFOR_DATA_DIR` and `NEFOR_SESSIONS_DIR`, disable
all optional real providers (including OpenRouter), and keep INFO engine startup
logs in a single per-run file across replacements. The scenario creates its
own working directory and selects its own mock script. After `tui-driver`
passes, run the companion check before the recipe removes the run data:

```sh
bun --no-env-file tests/tui/assert-session-switch.ts "$bundle" "$sessions_dir" "$engine_log"
```

Use the bundle from this invocation, not the most recent bundle from a shared
artifact directory. Do not register this as a passing stock test using a staged
example agent adapter.
