# Session coverage

The TUI proves that /new clears the old transcript, the picker names the saved
session by its first prompt, selection restores the answer, and missing startup
resume reports an error (F-sessions-01–03 and 08). Headless resume preserves the
session ID, presents the old prompt exactly once to the mock, and retains the
original working directory in the system context (04–05 and 07).

F-sessions-06 checks the model echoed by the mock on the actual resumed request,
not the footer. Cold CLI resume with a prompt starts with a different default;
in-process /resume distinguishes the opening model, last-used model, and a later
selection that was never used. Before the first qualified `/model` command,
the TUI waits for `mock-plugin  [connected]` in the model picker: the startup
footer can show the configured model before the provider registers. A fresh
CLI session still uses the startup default. In-process switch failure and empty
session pruning (09–10) are source-only. The picker scenario does not require
switching to stay in one process (14; planned to change).

For F-sessions-11, the TUI waits for the second answer and its completed
usage line. The `rewind` scenario then sends Escape and waits for a one-line
fixture frame before sending the second Escape. Only the disposable chat
view is wrapped: while the real controller has armed the first Escape, the
marker replaces the expensive transcript paint that would otherwise run
inside the gesture window. The picker and all later checks use the stock
view. For F-sessions-12 the test presses Space in the picker and checks that
the composer contains the restored prompt. The scenario keeps the large
retained page, edits the restored prompt, and checks the revised branch again
after `/resume` (F-sessions-13).

The headless `large-history` scenario also resumes a conversation whose full
internal history snapshot would exceed the event limit, but whose provider
request fits. The mock checks that all three prior pages arrive in order.

`host-teardown` (F-sessions-14) starts a new session after an answered
turn. The provider observes the first host's killed result and the second
host's distinct start before it accepts the fresh prompt.

`private-file-only` copies only the session JSONL into a new workspace and
reopens it with the native wrapper, connector and TUI. It compares transcript
text and message/turn identities and checks that reopening causes no generation.
A real qualified `/model` request is acknowledged by the mock provider and
recorded by the conversation manager. The TUI records each acknowledgement's
source and the resulting provider, model, and reasoning effort immediately
after each delivery. A provider-origin lookalike, late provider hello, and
stale same-opening engine restore all arrive after the confirmed choice.

`absent-effort` switches between two offline provider processes through the
TUI and generates a turn with no reasoning effort. Only the session JSONL is
copied into a new workspace. The reopened TUI starts on the recorded pair
with a nonempty boot effort. The test checks that the first history
acknowledgement clears it immediately and the first actual provider request
omits effort.
