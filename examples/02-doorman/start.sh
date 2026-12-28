#!/bin/sh
# Opens the door, like the room's start.sh. The word after it goes to init.lua, and says who
# the doorman is.

here=$(cd "$(dirname "$0")" && pwd)
exec nefor-engine nefor-lua-executor "$here" "$NEFOR_DATA_DIR" "$@"
