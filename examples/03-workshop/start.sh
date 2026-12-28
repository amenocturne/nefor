#!/bin/bash
set -eu
# The manager and supervisor source this script, so $0 still names their launcher.
here=$(cd "$(dirname "$0")" && pwd)
: "${NEFOR_DEV_DIR:?Run just run-example ${here##*/} from the Nefor checkout}"
config=${NEFOR_CONFIG_DIR:?Set the absolute path to the example folder}
data=${NEFOR_DATA_DIR:?Set the absolute path to a data folder}

# Programs the engine starts have their own process groups and cannot read
# directly from this terminal. Give the reviewer a pipe from the foreground.
if [[ ${1:-} == you || ${read_stdin:-} == 1 ]]; then
  exec 3< <(cat)
  reader=$!
  trap 'kill "$reader" 2>/dev/null || true' EXIT
  nefor-engine nefor-lua-executor "$config" "$data" "$@"
else
  exec nefor-engine nefor-lua-executor "$config" "$data" "$@"
fi
