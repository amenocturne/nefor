# Session coverage

The TUI proves that /new clears the old transcript, the picker names the saved
session by its first prompt, selection restores the answer, and missing startup
resume reports an error (F-sessions-01–03 and 08). Headless resume preserves the
session ID, presents the old prompt exactly once to the mock, and retains the
original working directory in the system context (04–05 and 07).

F-sessions-06 was not reproduced: the mock's answer reported the new startup
default on restart, even after explicit TUI model selection. The provider's
footer label is not evidence of the requested model. The pack does not enshrine
either model outcome pending clarification. In-process switch failure and empty
session pruning (09–10) are source-only; rewind (11–13) remains unverified. The
picker scenario does not require switching to stay in one process (14; planned
to change).
