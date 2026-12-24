#!/bin/sh
# Opens the room. The engine starts and runs one program, which runs init.lua. What the room
# prints comes to this terminal, and Ctrl+C closes everything.
#
# `nefor` is a bigger one of these. It is made for an agent, with a screen and sessions.

here=$(cd "$(dirname "$0")" && pwd)
exec nefor-engine nefor-lua-executor "$here" "$NEFOR_DATA_DIR" "$@"
