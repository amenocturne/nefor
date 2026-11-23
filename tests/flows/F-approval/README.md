# Workflow approval

The permission popup, its response, and live session switches require the TUI.
Classifier failure also runs headlessly: the fixture passes the local package
version check, then fails classification. The CLI must report that error
without running the workflow, even in yolo mode.

The waits for the two permission popups allow 20 seconds because each
includes compiling a different workflow. A cold compile reached the cache
write about 12 seconds after submit on the debug build, already past the
ordinary 10-second UI wait. The popup detail and decision checks are unchanged.
