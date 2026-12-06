#!/usr/bin/env bash

set -u

# The scenario recipe already built or prepared these exact runtime binaries.
repo=$(cd "$(dirname "$0")/../.." && pwd)
target="${CARGO_TARGET_DIR:-$repo/target}"
if [[ "$target" != /* ]]; then target="$repo/$target"; fi
if [[ ${1:-} == --supervised ]]; then
  shift
  # Darwin limits the address length; use a short path relative to the launched cwd.
  socket_dir=$(mktemp -d .nefor-pty.XXXXXX) || exit 1
  trap 'rmdir "$socket_dir"' EXIT
  TMPDIR="$socket_dir" NEFOR_RUNTIME_ROOT="$repo" "$target/debug/nefor" run "$@"
else
  "$target/debug/nefor" "$@"
fi
status=$?
printf '\nNEFOR_EXIT_CODE=%s\n' "$status"
exit "$status"
