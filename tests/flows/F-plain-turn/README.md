# Plain-turn coverage

F-plain-turn-03–05 verify a single settled answer, dismissal of thinking, and
recall of a phrase supplied by the user. The star is a unique visible marker
for counting answer copies. The headless check (06) verifies that a tool round
produces only the final JSON answer. Optimistic echo, first-delta transition,
flush ordering, and reasoning expansion (01–02, 07–08) are source-only in the
spec.

The `openai` variant (06) runs the same turn against a service that speaks OpenAI's
protocol, through `plugins/openai`: `service.ts` is that service. It also checks a resumed
session, a service that is busy at first, one that refuses, and a program that dies in the
middle of an answer.

The `provider-pressure` variant (10–11) interleaves two mock provider bursts
with three real terminal submissions during a live turn. Both turns must
answer and settle, and a delivery trace must show the validated deltas reaching
MAG in order without the raw reports, which remain available elsewhere on the
bus. This checks routing; the Engine's writer queues have no cap, so there is
no overflow behavior to check.
