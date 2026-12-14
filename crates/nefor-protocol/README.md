# nefor-protocol

The engine and its clients share `bus` control messages, process spawn specs,
line framing and lag reporting. The engine stores strings, not NCP envelopes.

The executor encodes its own `event_log::LogEntry` as a string on publication
and decodes it on read. Rust plugins and tests can use the separate NCP
codecs to exchange envelopes with the Lua composition.

See the current protocol behavior in ../../docs/protocol.md.
