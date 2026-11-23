# Manual compaction

TUI only: the headless CLI has no interactive `/compact` command. The mock
does not support native compaction; check that the manual request produces
a compaction failure, not that a compacted context is saved or reused.
