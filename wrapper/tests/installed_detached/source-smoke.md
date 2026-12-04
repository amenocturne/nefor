# Opt-in installed-source witness controls

Use `source-smoke.sh` on a disposable install made by the real source installer,
not on a release fixture or on the retained original witness. Pass the approved
full commit, descriptor schema, disposable HOME, XDG config root, data root,
public `nefor` symlink, and a new artifact directory under the worktree's `tmp/`.
The script does not install or restamp assets. Run on Apple Silicon with `jq`,
`codesign`, and the managed `tui-driver`. The app gets a clean environment with
stock mock, file-only Git, no IP networking, a non-Git cwd and a short non-Git
`TMPDIR`. The CLI control expects the current stdout session-header contract;
older embedded installs may have printed that header on stderr.

The controls verify the symlink, descriptor revision, cached checkout, complete
signed binary inventory and SHA-256 digests, then compare public/direct `--version`
and raw CLI output. Only a validated session UUID, bound to its own journal, is
excluded from the byte comparison. The PTY control checks the actual private
roles and waits for a successful persisted stock turn before sending `/quit`.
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

## Isolate normal shutdown ordering

[session-end-order.sh](session-end-order.sh) is a diagnostic witness for the
known failure, not a passing shutdown acceptance test. Run it with Bash against
an already installed `split-v2` revision, passing the full revision, disposable
HOME, XDG config root, data root, public launcher, and an absent artifact
directory. It verifies the installed inventory, completes distinct stock mock
turns on either side of `/new`, verifies that the TUI survives replacement of
both private roles, then exercises `/quit`. It succeeds only when both writers
record a successful `sessions.flush_done` without `sessions.session_end`, and
the broker acceptance precedes the Sessions append exception in both generations.
The zero app exit and explicit PTY service stop are separate observations.
This witness does not exercise a pending action or executor loss.

## Why the shutdown checks are separate

In the original split install the recovered journal ended with the correct
`sessions.flush_done`. The shutdown callback then tried to append
`sessions.session_end` after the executor had accepted shutdown. The executor
transport rejected it before submission; the diagnostic is not evidence that
an incorrect append was committed or that the previous flush failed. It is an
ordinary lifecycle send that was never admitted. The engine's narrow drain
exception for action settlements must not become an ordinary-append exception.
Resolving the lifecycle ordering or semantics requires coordination with the
engine/composition owners, not a launcher fallback or a suppressed diagnostic.

The original app child returned zero, but the harness immediately waited on the
still-live `tui-driver session start` service. Client-owned sessions deliberately
stay alive after child exit. Capture the final artifacts, explicitly stop the
exact control socket, then reap the driver; keep these results distinct.
