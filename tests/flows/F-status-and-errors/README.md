# Status and error coverage

The TUI checks effort, throughput, unavailable usage, rendered overload, and
normal versus abnormal exit (F-status-and-errors-02–03, 05, 07–08, 10). The
headless check requires a useful JSON error and a nonzero exit (09). It does not
require a mismatch between the reported and requested model labels (04).
Model selection, usage deduplication, and transport retry (01, 06, 11) are
source-only in the spec; 12–15 need live providers.
