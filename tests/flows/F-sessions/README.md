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
session pruning (09–10) are source-only. The picker scenario does not require
switching to stay in one process (14; planned to change).

For F-sessions-11, the TUI waits for the second answer and its completed
usage line before sending two distinct Escape presses, separated by a short
screen-idle wait. For F-sessions-12 it selects the earlier prompt and presses
Space, then checks that the composer contains that prompt. It does not submit
an edit or check branch preservation (F-sessions-13).
