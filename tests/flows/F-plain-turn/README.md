# Plain-turn coverage

F-plain-turn-03–05 verify a single settled answer, dismissal of thinking, and
recall of a phrase supplied by the user. The star is a unique visible marker
for counting answer copies. The headless check (06) verifies that a tool round
produces only the final JSON answer. Optimistic echo, first-delta transition,
flush ordering, and reasoning expansion (01–02, 07–08) are source-only in the
spec.

The `provider-pressure` variant (10–11) interleaves two mock provider bursts
with three real terminal submissions during a live turn. Both turns must
answer and settle, and a delivery trace must show the validated deltas reaching
MAG in order without the raw reports, which remain available elsewhere on the
bus. This checks routing below queue capacity, not overflow behavior.

The \`mag-overflow\` variant (12) fills the real MAG write queue just before a
required validated delta during a mock turn. It checks the Engine-origin
fact at example agent dispatch, a correlated request error without a MAG terminal,
and the visible transcript error and idle sidebar after MAG exits. The test
controls when the mock provider releases its delta; it does not inject a
transport fact or alter the Engine's queue policy.
