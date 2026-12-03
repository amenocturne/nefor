# Provider-owned history witness (WIP, does not change stock behavior)

Starting evidence: `experiment/lib-provider-own-history` (`c996dad9`), then
`experiment/provider-own-history-rich-facts` (`e8fe251e`). The old witness included
one synthetic completed turn and a first fresh native wire request for text,
linked tool output, and linked PNG. Bring the observation to a disposable copy
of the real starter before changing provider delivery or startup wiring.

This test-only fold has no manager service object or effectful handler. It
observes ordered entries before activation, uses canonical recorded facts and
image evidence (not projection deltas), and distinguishes cold seed adoption,
cooperative chunks, and fresh/reset boundaries. A fault blocks projection.

Still to do: attach it to the copied starter's ordered fold before session load;
compare at each live lowering against the stock native request without sending
any second request. Send distinct turns with linked file text and image, remove
the input PNG before resume, and test cold seed and framed replay separately.
Compare request IDs, full lowered bodies and both observed watermarks at the
invoke position; require one physical delivery and no replayed side effects.
Compare compaction at the accepted sequence, not current head, against the
existing native ChatGPT loopback HTTP witness and test rewind; check the
project-skill context path and verify prior markers are absent from next Begin
and generate phases (native adapter lowering still necessarily has history).

Nothing here edits the production starter or changes wrapper/restart behavior.
