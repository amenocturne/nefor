# Workflow approval

The permission popup, its response, and live session switches require the TUI.
Classifier failure also runs headlessly: the fixture passes the local package
version check, then fails classification. The CLI must report that error
without running the workflow, even in yolo mode.
