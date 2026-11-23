# Busy input and interruption

TUI only: the CLI accepts one prompt and does not expose the live composer,
queued row, or Esc gestures.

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

The newer busy cases wait for a live reasoning line emitted by the mock after
it has accepted the original request. Pacing the next chunk keeps that request
open while the driver waits for the queued row and sends the keys. The short
idle wait separates two Escape bytes into distinct keypresses. The single-Esc
case checks eventual steering, not the precise 600 ms threshold: this TUI does
not expose when the steering request is armed or sent.
