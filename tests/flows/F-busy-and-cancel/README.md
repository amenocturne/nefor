# Busy input and interruption

TUI only: the CLI accepts one prompt and does not expose the live composer,
queued row, or Esc gestures. The mock uses `yolo` so the scripted PTY-polling
workflows start without a permission popup. The test needs those workflows
running at their gates when it sends Esc; approval behavior is covered by
`F-approval`.

- F-busy-and-cancel-01 and F-busy-and-cancel-09: the follow-up moves from the
  queued row to the editable composer after double Esc.
- F-busy-and-cancel-02: without Esc, the first turn finishes its tool round
  without the follow-up. The mock answers the follow-up only after it sees the
  original answer in history.
- F-busy-and-cancel-03: two follow-ups are submitted separately while the lead
  request is in flight, without Esc. The mock answers only if the next request
  adds one user message after the lead answer, with the two texts joined by
  exactly one newline in submission order.
- F-busy-and-cancel-04 and F-busy-and-cancel-05: after one Esc, the follow-up
  appears after the tool row. The mock renders a successful answer only if
  its next request contains the tool result followed by exactly one copy of
  the follow-up. The first request accepts only the original prompt for this
  turn.
- F-busy-and-cancel-07 and F-busy-and-cancel-08: one Esc without queued text
  leaves the lead running; two Esc presses can stop it and a later turn works.

The scenario waits for the visible lead turn or queued row before acting.
The mock holds each scripted response until the driver explicitly releases it
by changing the PTY width (181–184); these resizes are fixture signals, not
product assertions. Cancellation cases never get a release. The mock's
bounded polling deadline fails the script instead of completing a held turn.
For a single Esc, the visible thinking counter lets the 600 ms window elapse
before release; the assertions check continued execution or eventual
steering, not the exact threshold.

- F-busy-and-cancel-10: stop a different, active lead turn before releasing
  the detached workflow at width 185. The survivor's own panel must show
  both nodes succeeding.
- F-busy-and-cancel-11: after the survivor finishes, leave the collection
  prompt visibly unsubmitted before pressing Enter. The mock checks the
  first provider request after the held lead: the workflow result and the
  exact human prompt must arrive as fresh input in that same request. An
  early request or a prompt without the result fails even if a later request
  contains both.
- F-busy-and-cancel-12: triple Esc during a lead turn stops both detached
  workflows at their held nodes. Neither fixture is released.
- F-busy-and-cancel-16: idle double Esc opens rewind. A fresh pair closes
  the picker without reopening it or stopping the held workflow. After
  observing each picker transition, the driver resizes the PTY to start the
  next fixture node. It waits until that active node displays at least one
  elapsed second, past the 600 ms Esc window, before the next gesture or
  assertion. This uses time since the observed transition, not the age of
  the run or screen idleness. The final `resize-gate` is left unreleased.
- F-busy-and-cancel-13: from that closed-picker, still-running state, a
  separate idle triple Esc stops the named workflow at its unreleased gate.
- F-busy-and-cancel-14: interrupt after the first visible text chunk, before
  the delayed tail; the next mock request must contain only the answer prefix.
- F-busy-and-cancel-15: the first visible reasoning chunk proves the provider
  request started. Double Esc while the rest of the reasoning and all answer
  text are still held. The mock checks that the next request has an assistant
  message containing exactly `[interrupted by user]` between the two prompts.

Double and triple Esc use adjacent, self-delimiting CSI-u Escape sequences:
no screen wait separates presses. Bare Esc bytes arriving together can be
interpreted as one modified key.

Not mapped: F-busy-and-cancel-06 (single Esc with two queued messages and a
held final answer showed the queued text, but did not expose a separate steer
rejection or prove queue retention *after* rejection). F-busy-and-cancel-17
and F-busy-and-cancel-18: with a detached workflow visibly pending, Ctrl+D,
`/quit`, `/exit`, and double Ctrl+C all exited with status 0; the first Ctrl+C
showed the second-press warning. Exit alone cannot distinguish interrupt-all
from ordinary process teardown.

`sidebar-stop` (F-busy-and-cancel-19) confirms `x` on the active lead
row after its first answer chunk. The retry checks the preceding user
prompt and exact interrupted assistant prefix. After exit, the launcher
checks that the same host handled both turns, the manager recorded A as
interrupted and B as completed, and neither turn ended the host.

`slash-stop` (F-busy-and-cancel-20) repeats the same prefix and host checks
using the prompt command `/stop`, without sidebar focus or Escape timing.
