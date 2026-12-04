#!/usr/bin/env bash

set -u

# The scenario recipe already built or prepared these exact runtime binaries.
repo=$(cd "$(dirname "$0")/../.." && pwd)
target="${CARGO_TARGET_DIR:-$repo/target}"
if [[ "$target" != /* ]]; then target="$repo/$target"; fi
if [[ ${1:-} == --supervised ]]; then
  shift
  mkdir -p "$NEFOR_DATA_DIR/bin" "${NEFOR_SESSIONS_DIR:?}" || exit 1
  ln -s "$target/debug/nefor" "$NEFOR_DATA_DIR/bin/nefor-engine" || exit 1
  ln -sf "$target/debug/nefor-tui" "$NEFOR_DATA_DIR/bin/nefor-tui" || exit 1
  # Darwin limits the address length; use a short path relative to the launched cwd.
  socket_dir=$(mktemp -d .nefor-pty.XXXXXX) || exit 1
  trap 'rmdir "$socket_dir"' EXIT
  TMPDIR="$socket_dir" NEFOR_RUNTIME_ROOT="$repo" "$target/debug/nefor-wrapper" \
    "$NEFOR_DATA_DIR" "$NEFOR_CONFIG_DIR" "$NEFOR_CONFIG_DIR/chat/init.lua" -- "$@"
else
  "$target/debug/nefor" "$@"
fi
status=$?
printf '\nNEFOR_EXIT_CODE=%s\n' "$status"
exit "$status"
