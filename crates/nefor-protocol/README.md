# nefor-protocol

The engine and its clients share `bus` control messages, process spawn specs,
line framing and lag reporting. The engine stores strings, not NCP envelopes.

The executor encodes its own `event_log::LogEntry` as a string on publication
and decodes it on read. The executor also parses NCP envelopes with the
separate codecs.

See the current protocol behavior in ../../docs/protocol.md.
