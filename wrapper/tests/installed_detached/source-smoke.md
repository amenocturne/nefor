# Opt-in installed-source witness controls

Use `source-smoke.sh` on a disposable install made by the real source installer,
not on a release fixture or on the retained original witness. Pass the approved
full commit, descriptor schema, disposable HOME, XDG config root, data root,
public `nefor` symlink, and a new artifact directory under the worktree's `tmp/`.
The script does not install or restamp assets. Run on Apple Silicon with `jq`,
`codesign`, and the managed `tui-driver`. The app gets a clean environment with
stock mock, file-only Git, no IP networking, a non-Git cwd and a short non-Git
`TMPDIR`. The CLI control expects answer-only stdout and a session header on stderr.

The controls verify the symlink, descriptor revision, cached checkout, complete
signed binary inventory and SHA-256 digests, then compare public/direct `--version`
and compare unmodified CLI stdout against the expected mock answer, byte for byte.
Each stderr session UUID must match the sole journal for that invocation. The
PTY control checks the actual private roles and waits for a successful persisted stock turn before sending `/quit`.
This is not the executor-loss or prepared-write witness.

## Build and run the combined witness

1. Pin the combined, clean source commit before installation. Use verified local
   inputs for Git, Lua rocks and the classifier. Keep final install paths,
   descriptor digest, role digests/signatures and version output with the evidence.
   Do not substitute binaries or restamp an old descriptor. Run negative
   descriptor cases in their own disposable roots, not in the positive install.
2. For the loss case, use the helpers in `witness-lib.sh` in one retained Bash
   process. Track the exact TUI, broker, executor, connector and channel generation.
   After a durable controlled turn, confirm the intended executor died; prove no
   automatic replacement and no work during the blocked-input interval before
   sending explicit recovery. Compare the journal prefix byte-for-byte, then run
   `jq -se --arg session "$session" --arg request "executor-recovery-$generation"
   -f recovery-flush.jq resumed.jsonl` on the suffix. This checks correlated resume
   and flush, not shutdown lifecycle completion. Also verify the absence of the
   late-append diagnostic in the isolated log and check child exit independently
   of artifact capture, `stop` and service reaping.
3. For the prepared write, include `RUST_LOG=info,basic_tools::invocation=debug`
   in the app environment for **all** generations under test. Retain the actual
   installed basic-tools process's log (forwarded on stderr to the aggregate
   log) and capture a positive baseline before taking a negative observation.
   `prepared write execute received` counts native execute requests, including
   those refused at admission. `prepared write worker dispatched` counts work
   handed to the native worker, not completed writes. Both carry the native
   preparation `id`, without path/content/handle. Correlate that ID to the MAG
   firing via the actual bridge evidence. Compare all invocations in the
   recovery interval, not just repetitions of the original ID. Correlate the
   independent file effect, native result, tool settlement, conversation fact
   and MAG output separately. A missing log without the positive baseline is
   not evidence of no invocation; neither of these messages proves a write
   completed or MAG received/recorded it.

## Verify shutdown separately

The engine's [`private_session_finalization` test](../../../engine/tests/owned_lua_executor.rs)
checks the live log and the journal: exactly one matching Sessions end, after
any eligible Action result, with sync confirmed before host finish. A successful
turn flush or a zero exit status alone is not evidence of finalization.

For an installed PTY run, capture the final artifacts and the app child's
exit status independently. Explicitly stop the exact control socket, then
reap the driver; client-owned sessions outlive the app child.
