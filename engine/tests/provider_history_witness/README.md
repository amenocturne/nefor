# Provider-owned history witnesses

Starting experiments: `c996dad9` and `e8fe251e` tested the first native request
for text, linked tool output, and a linked PNG on synthetic accepted history.
The private fold now lives in `lua/libs/provider-history.lua`. It reads canonical
facts and image receipts at an invocation's original bus position. It does not
hold a manager service object or publish effects.

The disposable example agent tests real image settlement, framed and cold
resume after deleting the source PNG, and a senderless legacy accepted text
fact. The physical mock sees one request per invocation and the full context.
The lead Begin sees only the new prompt, and the generation envelope carries
no conversation body. The shadow variant compares lowered requests and
watermarks against the shared-reader control without a second physical send.

The routed loopback cases cover native checkpoint compatibility and fallback,
follow-up generation and rewind. The separate alias case compares two
same-model peers with different names and checks per-invocation prefix and
recipient against the shared-reader control. The cold native checkpoint and
interleaved worker deltas are not established by the image and lead tests.

The witnesses do not change the production example config, engine restart, or
session-switch implementation.
