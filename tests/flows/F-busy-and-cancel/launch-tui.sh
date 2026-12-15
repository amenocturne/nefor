#!/usr/bin/env bash
set -euo pipefail
printf 'brass\n' > busy-tool-fixture.txt
# The mock has pipe stdin, not the TUI's PTY. Give the fixture its own way
# to observe the driver's resize signal without reading the app's input.
NEFOR_BUSY_TTY=$(tty)
export NEFOR_BUSY_TTY
exec "$NEFOR_FLOW_BIN" --permission-mode yolo
